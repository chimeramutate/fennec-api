// The glue to Portix only exists in the WebAssembly build; tests run the rest natively.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
//! API Client for Portix: requests kept in collections, sent through
//! Portix's `http`, and collections imported from and exported to Postman.

pub mod model;
pub mod postman;

#[cfg(target_arch = "wasm32")]
mod glue {
    use std::cell::RefCell;

    use portix_extension::guest::portix::extension::{files, http, storage};
    use portix_extension::guest::{Guest, export_extension};
    use portix_extension::ui::{Field, NavGroup, NavItem, Node, Pair, Row, Tab, TextStyle};

    use crate::model::{self, Auth, BodyMode, Collection, Kv, Request};
    use crate::postman;

    /// The private file of each collection, in the order shown.
    const KEY: &str = "collections";
    /// The most of an answer's body shown; the rest is cut.
    const SHOWN: usize = 1 << 20;

    struct Answer {
        status: u16,
        millis: u32,
        headers: Vec<(String, String)>,
        body: String,
    }

    struct State {
        loaded: bool,
        /// (file name, collection), in the order shown.
        collections: Vec<(String, Collection)>,
        /// (collection, request) open.
        open: Option<(usize, usize)>,
        /// The collection's own page in place of the request.
        settings: bool,
        /// The request's tab: params, auth, headers or body.
        tab: &'static str,
        /// The answer's tab: body or headers.
        answer_tab: &'static str,
        answer: Option<Result<Answer, String>>,
        notice: Option<(String, bool)>,
        /// The collection asked about before it is deleted.
        dropping: Option<usize>,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State {
            loaded: false,
            collections: Vec::new(),
            open: None,
            settings: false,
            tab: "params",
            answer_tab: "body",
            answer: None,
            notice: None,
            dropping: None,
        });
    }

    fn pairs(id: &str, rows: &[Kv], key_label: &str) -> Node {
        let rows = rows.iter().map(|r| Pair { key: r.key.clone(), value: r.value.clone(), on: r.on }).collect();
        Node::Pairs { id: id.into(), rows, key_label: key_label.into(), value_label: "Value".into() }
    }

    fn field(name: &str, label: &str, value: &str) -> Field {
        Field { name: name.into(), label: label.into(), value: value.into(), ..Default::default() }
    }

    /// A form whose every keystroke is kept: no button.
    fn live(id: &str, fields: Vec<Field>) -> Node {
        Node::Form { id: id.into(), fields, submit: String::new(), inline: false, change: Some(id.into()) }
    }

    impl State {
        fn load(&mut self) {
            self.loaded = true;
            let names: Vec<String> = serde_json::from_str(&storage::get(KEY).unwrap_or_default()).unwrap_or_default();
            self.collections = names
                .into_iter()
                .filter_map(|n| {
                    let text = files::read(&n).ok().flatten()?;
                    Some((n, serde_json::from_str(&text).ok()?))
                })
                .collect();
            self.open_first();
        }

        fn open_first(&mut self) {
            self.open = self.collections.iter().position(|(_, c)| !c.requests.is_empty()).map(|c| (c, 0));
        }

        /// Writes collection `ci` and the list; a failure is said.
        fn save(&mut self, ci: usize) {
            let Some((name, c)) = self.collections.get(ci) else { return };
            let wrote = files::write(name, &serde_json::to_string(c).unwrap_or_default()).and_then(|_| self.save_list());
            if let Err(e) = wrote {
                self.notice = Some((format!("Could not save: {e}"), true));
            }
        }

        fn save_list(&self) -> Result<(), String> {
            let names: Vec<&String> = self.collections.iter().map(|(n, _)| n).collect();
            storage::set(KEY, &serde_json::to_string(&names).unwrap_or_default())
        }

        /// A new collection, with a file name not in use.
        fn add(&mut self, c: Collection) -> usize {
            let n = (1..).find(|n| !self.collections.iter().any(|(f, _)| *f == format!("c{n}.json"))).unwrap_or(1);
            self.collections.push((format!("c{n}.json"), c));
            let ci = self.collections.len() - 1;
            self.save(ci);
            ci
        }

        /// Changes the open request and keeps it.
        fn edit(&mut self, change: impl FnOnce(&mut Request)) {
            let Some((ci, ri)) = self.open else { return };
            let Some(r) = self.collections.get_mut(ci).and_then(|(_, c)| c.requests.get_mut(ri)) else { return };
            change(r);
            self.save(ci);
        }

        /// Changes the open request's collection and keeps it.
        fn edit_collection(&mut self, change: impl FnOnce(&mut Collection)) {
            let Some((ci, _)) = self.open else { return };
            change(&mut self.collections[ci].1);
            self.save(ci);
        }

        fn show(&mut self, open: Option<(usize, usize)>) {
            self.open = open;
            self.answer = None;
            self.settings = false;
        }

        fn new_request(&mut self) {
            let ci = match self.open {
                Some((ci, _)) => ci,
                None => self.add(Collection { name: "My requests".into(), auth: Auth::None, ..Default::default() }),
            };
            let c = &mut self.collections[ci].1;
            c.requests.push(Request::new(&format!("Request {}", c.requests.len() + 1)));
            let ri = c.requests.len() - 1;
            self.show(Some((ci, ri)));
            self.tab = "params";
            self.save(ci);
        }

        fn import(&mut self, text: &str) {
            match postman::import(text) {
                Ok((c, left_out)) => {
                    let (name, count) = (c.name.clone(), c.requests.len());
                    let ci = self.add(c);
                    self.show((count > 0).then_some((ci, 0)));
                    let mut said = format!("Imported {count} request{} from {name}.", if count == 1 { "" } else { "s" });
                    if !left_out.is_empty() {
                        said += &format!(" Left out, as this extension has no place for them: {}.", left_out.join(", "));
                    }
                    self.notice = Some((said, false));
                }
                Err(e) => self.notice = Some((format!("Could not import: {e}"), true)),
            }
        }

        fn send(&mut self) {
            let Some((ci, ri)) = self.open else { return };
            let c = &self.collections[ci].1;
            let r = &c.requests[ri];
            self.answer = Some(r.wire(c).and_then(|(url, headers, body)| {
                let headers = headers.into_iter().map(|(name, value)| http::Header { name, value }).collect();
                http::send(&http::Request { method: r.method.clone(), url, headers, body }).map(|a| Answer {
                    status: a.status,
                    millis: a.millis,
                    headers: a.headers.into_iter().map(|h| (h.name, h.value)).collect(),
                    body: a.body,
                })
            }));
        }

        fn delete_request(&mut self) {
            let Some((ci, ri)) = self.open else { return };
            let c = &mut self.collections[ci].1;
            c.requests.remove(ri);
            let left = c.requests.len();
            self.show((left > 0).then(|| (ci, ri.min(left - 1))));
            self.save(ci);
        }

        fn drop_collection(&mut self, ci: usize) {
            if ci >= self.collections.len() {
                return;
            }
            let (file, c) = self.collections.remove(ci);
            let _ = files::remove(&file);
            self.open_first();
            self.answer = None;
            self.settings = false;
            self.notice = Some(match self.save_list() {
                Ok(()) => (format!("Deleted {}.", c.name), false),
                Err(e) => (format!("Could not save: {e}"), true),
            });
        }

        fn view(&self) -> Node {
            let mut side = vec![Node::row(vec![
                Node::Button { id: "new".into(), label: "New request".into(), primary: true },
                Node::File { id: "import".into(), label: "Import Postman…".into(), read: true },
            ])];
            if self.collections.is_empty() {
                side.push(Node::text("No requests yet.", TextStyle::Muted));
            } else {
                let groups = self
                    .collections
                    .iter()
                    .enumerate()
                    .map(|(ci, (_, c))| NavGroup {
                        label: c.name.clone(),
                        items: c
                            .requests
                            .iter()
                            .enumerate()
                            .map(|(ri, r)| NavItem { id: format!("{ci}/{ri}"), label: format!("{}  {}", r.method, r.path().join(" / ")) })
                            .collect(),
                    })
                    .collect();
                side.push(Node::Nav { id: "open".into(), groups, selected: self.open.map(|(c, r)| format!("{c}/{r}")) });
            }
            let mut main = Vec::new();
            if let Some((text, error)) = &self.notice {
                main.push(Node::text(text.clone(), if *error { TextStyle::Error } else { TextStyle::Muted }));
            }
            match self.open.and_then(|(ci, ri)| Some((ci, self.collections.get(ci)?.1.requests.get(ri)?))) {
                Some((ci, _)) if self.settings => self.collection_page(&mut main, &self.collections[ci].1),
                Some((ci, r)) => self.request_page(&mut main, &self.collections[ci].1, r),
                None => main.push(Node::Empty {
                    title: "Send your first request".into(),
                    text: "Make a new request, or import a collection exported from Postman (format v2.1 or v2.0).".into(),
                }),
            }
            if let Some(ci) = self.dropping {
                let name = self.collections.get(ci).map_or("", |(_, c)| c.name.as_str());
                main.push(Node::Confirm {
                    id: "drop".into(),
                    title: format!("Delete {name}?"),
                    text: "Its requests and variables are removed from Portix. Export it first to keep a copy.".into(),
                    confirm: "Delete".into(),
                });
            }
            Node::Split { side, main }
        }

        fn request_page(&self, main: &mut Vec<Node>, c: &Collection, r: &Request) {
            // Where it is (a click opens the collection), its name, and Delete.
            let mut place = vec![c.name.clone()];
            place.extend(r.folder.iter().cloned());
            main.push(Node::row(vec![
                Node::Button { id: "settings".into(), label: format!("{} ›", place.join(" › ")), primary: false },
                Node::Form { id: "name".into(), fields: vec![field("name", "", &r.name)], submit: String::new(), inline: true, change: Some("name".into()) },
                Node::Button { id: "delete".into(), label: "Delete".into(), primary: false },
            ]));
            // The address bar: method, url, Send.
            main.push(Node::row(vec![
                Node::Select { id: "method".into(), label: String::new(), options: model::METHODS.map(String::from).to_vec(), selected: Some(r.method.clone()) },
                Node::Form {
                    id: "send".into(),
                    fields: vec![Field { placeholder: "https://api.example.com/users".into(), ..field("url", "", &r.url) }],
                    submit: "Send".into(),
                    inline: true,
                    change: Some("url".into()),
                },
            ]));
            let count = |label: &str, n: usize| if n == 0 { label.to_owned() } else { format!("{label} ({n})") };
            let params = r.params();
            let tabs = [
                ("params", count("Params", params.iter().filter(|p| p.on).count())),
                ("auth", "Authorization".to_owned()),
                ("headers", count("Headers", r.headers.iter().filter(|h| h.on).count())),
                ("body", if r.body_mode == BodyMode::None { "Body".to_owned() } else { format!("Body · {}", r.body_mode.label()) }),
            ];
            let tabs = tabs.into_iter().map(|(id, label)| Tab { id: id.into(), label }).collect();
            main.push(Node::Tabs { id: "tab".into(), tabs, selected: Some(self.tab.into()), closable: false, add: None });
            match self.tab {
                "auth" => {
                    main.push(Node::row(vec![Node::Select { id: "auth".into(), label: "Type".into(), options: model::AUTHS.map(String::from).to_vec(), selected: Some(r.auth.label().into()) }]));
                    match &r.auth {
                        Auth::Inherit => main.push(Node::text(format!("Uses the auth of {}: {}.", c.name, c.auth.label().to_lowercase()), TextStyle::Muted)),
                        a => auth_fields(main, "auth-edit", a),
                    }
                }
                "headers" => main.push(pairs("headers", &r.headers, "Key")),
                "body" => {
                    main.push(Node::row(vec![Node::Select { id: "body-mode".into(), label: "Type".into(), options: model::BODIES.map(String::from).to_vec(), selected: Some(r.body_mode.label().into()) }]));
                    match r.body_mode {
                        BodyMode::None => main.push(Node::text("This request has no body.", TextStyle::Muted)),
                        BodyMode::Form => main.push(pairs("form", &r.form, "Key")),
                        _ => main.push(live("body", vec![Field { multiline: true, ..field("body", "", &r.body) }])),
                    }
                }
                _ => main.push(pairs("params", &params, "Key")),
            }
            self.answer_part(main);
        }

        /// The answer under the request, as in Postman.
        fn answer_part(&self, main: &mut Vec<Node>) {
            let status = match &self.answer {
                Some(Ok(a)) => Node::text(
                    format!("{} {} · {} ms · {}", a.status, model::reason(a.status), a.millis, model::size(a.body.len())),
                    if a.status >= 400 { TextStyle::Error } else { TextStyle::Body },
                ),
                Some(Err(e)) => Node::text(e.clone(), TextStyle::Error),
                None => Node::text("Send the request to see the response here.", TextStyle::Muted),
            };
            main.push(Node::row(vec![Node::text("Response", TextStyle::Title), status]));
            let Some(Ok(a)) = &self.answer else { return };
            let tabs = vec![Tab { id: "body".into(), label: "Body".into() }, Tab { id: "headers".into(), label: format!("Headers ({})", a.headers.len()) }];
            main.push(Node::Tabs { id: "answer".into(), tabs, selected: Some(self.answer_tab.into()), closable: false, add: None });
            if self.answer_tab == "headers" {
                let rows = a.headers.iter().enumerate().map(|(i, (n, v))| Row { id: i.to_string(), cells: vec![n.clone(), v.clone()], status: None }).collect();
                main.push(Node::Table { id: "answer-headers".into(), columns: vec!["Header".into(), "Value".into()], rows, selected: None, search: None, checked: None, copy: true });
                return;
            }
            let mut body = model::pretty(&a.body);
            if body.len() > SHOWN {
                let mut cut = SHOWN;
                while !body.is_char_boundary(cut) {
                    cut -= 1;
                }
                body.truncate(cut);
                body += "\n… cut here: the answer is larger than 1 MB.";
            }
            main.push(Node::Log { text: body, lines: Vec::new(), columns: Vec::new(), follow: None, older: None });
        }

        fn collection_page(&self, main: &mut Vec<Node>, c: &Collection) {
            main.push(Node::row(vec![Node::Button { id: "back".into(), label: "‹ Back to the request".into(), primary: false }]));
            main.push(live("collection", vec![field("name", "Collection name", &c.name)]));
            main.push(Node::text("Variables, used as {{key}}", TextStyle::Title));
            main.push(pairs("variables", &c.variables, "Variable"));
            main.push(Node::text("Authorization, for requests that inherit it", TextStyle::Title));
            let auths = model::AUTHS[1..].iter().map(|a| a.to_string()).collect();
            main.push(Node::row(vec![Node::Select { id: "collection-auth".into(), label: "Type".into(), options: auths, selected: Some(c.auth.label().into()) }]));
            auth_fields(main, "collection-auth-edit", &c.auth);
            main.push(Node::row(vec![
                Node::Save { id: "export".into(), label: "Export to Postman…".into(), name: postman::file_name(c), content: postman::export(c) },
                Node::Button { id: "drop-ask".into(), label: "Delete collection".into(), primary: false },
            ]));
        }

        fn event(&mut self, id: &str, value: &str) {
            if id != "drop" {
                self.notice = None;
            }
            let form: serde_json::Value = serde_json::from_str(value).unwrap_or_default();
            let text = |k: &str| form[k].as_str().unwrap_or_default().to_owned();
            let rows = || serde_json::from_str::<Vec<Kv>>(value).unwrap_or_default();
            let auth_from = |auth: &Auth| match auth {
                Auth::Bearer { .. } => Auth::Bearer { token: text("token") },
                Auth::Basic { .. } => Auth::Basic { username: text("username"), password: text("password") },
                Auth::ApiKey { .. } => Auth::ApiKey { key: text("key"), value: text("value") },
                a => a.clone(),
            };
            match id {
                "new" => self.new_request(),
                "import" => self.import(value),
                "open" => {
                    let mut parts = value.split('/').map(|p| p.parse::<usize>().ok());
                    if let (Some(Some(ci)), Some(Some(ri))) = (parts.next(), parts.next()) {
                        self.show(Some((ci, ri)));
                    }
                }
                "name" => {
                    let name = text("name");
                    if !name.trim().is_empty() {
                        self.edit(|r| r.name = name.trim().to_owned());
                    }
                }
                "method" => self.edit(|r| r.method = value.to_owned()),
                "url" => self.edit(|r| r.url = text("url").trim().to_owned()),
                "send" => {
                    self.edit(|r| r.url = text("url").trim().to_owned());
                    self.send();
                }
                "params" => self.edit(|r| r.set_params(rows())),
                "headers" => self.edit(|r| r.headers = rows()),
                "auth" => self.edit(|r| r.auth = Auth::from_label(value)),
                "auth-edit" => self.edit(|r| r.auth = auth_from(&r.auth)),
                "body-mode" => self.edit(|r| r.body_mode = BodyMode::from_label(value)),
                "body" => self.edit(|r| r.body = text("body")),
                "form" => self.edit(|r| r.form = rows()),
                "tab" => self.tab = ["params", "auth", "headers", "body"].into_iter().find(|t| *t == value).unwrap_or("params"),
                "answer" => self.answer_tab = if value == "headers" { "headers" } else { "body" },
                "delete" => self.delete_request(),
                "settings" => self.settings = true,
                "back" => self.settings = false,
                "collection" => {
                    let name = text("name");
                    if !name.trim().is_empty() {
                        self.edit_collection(|c| c.name = name.trim().to_owned());
                    }
                }
                "variables" => self.edit_collection(|c| c.variables = rows()),
                "collection-auth" => self.edit_collection(|c| c.auth = Auth::from_label(value)),
                "collection-auth-edit" => self.edit_collection(|c| c.auth = auth_from(&c.auth)),
                "export" => self.notice = Some((format!("Exported to {value}."), false)),
                "drop-ask" => self.dropping = self.open.map(|(ci, _)| ci),
                "drop" => {
                    if let (Some(ci), "yes") = (self.dropping.take(), value) {
                        self.drop_collection(ci);
                    }
                }
                _ => {}
            }
        }
    }

    fn auth_fields(main: &mut Vec<Node>, id: &str, auth: &Auth) {
        match auth {
            Auth::Bearer { token } => main.push(live(id, vec![field("token", "Token", token)])),
            Auth::Basic { username, password } => {
                main.push(live(id, vec![field("username", "Username", username), Field { secret: true, ..field("password", "Password", password) }]))
            }
            Auth::ApiKey { key, value } => main.push(live(id, vec![field("key", "Header", key), field("value", "Value", value)])),
            _ => main.push(Node::text("No auth header is sent.", TextStyle::Muted)),
        }
    }

    struct ApiClient;

    impl Guest for ApiClient {
        fn render(_view: String) -> String {
            STATE.with_borrow_mut(|s| {
                if !s.loaded {
                    s.load();
                }
                s.view().to_json()
            })
        }

        fn event(_view: String, id: String, value: String) {
            STATE.with_borrow_mut(|s| {
                if !s.loaded {
                    s.load();
                }
                s.event(&id, &value)
            })
        }
    }

    export_extension!(ApiClient);
}
