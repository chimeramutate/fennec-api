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
    use portix_extension::ui::{Field, NavGroup, NavItem, Node, Row, Tab, TextStyle};

    use crate::model::{self, Collection, Request};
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
        /// (collection, request) open in the editor.
        open: Option<(usize, usize)>,
        answer: Option<Result<Answer, String>>,
        notice: Option<(String, bool)>,
        /// The collection asked about before it is deleted.
        dropping: Option<usize>,
        /// The editor's tab: request, response, headers or collection.
        tab: &'static str,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State { loaded: false, collections: Vec::new(), open: None, answer: None, notice: None, dropping: None, tab: "request" });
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

        fn request(&self) -> Option<&Request> {
            let (ci, ri) = self.open?;
            self.collections.get(ci)?.1.requests.get(ri)
        }

        fn new_request(&mut self) {
            let ci = match self.open {
                Some((ci, _)) => ci,
                None => self.add(Collection { name: "My requests".into(), ..Default::default() }),
            };
            let c = &mut self.collections[ci].1;
            c.requests.push(Request::new(&format!("Request {}", c.requests.len() + 1)));
            self.open = Some((ci, c.requests.len() - 1));
            self.answer = None;
            self.tab = "request";
            self.save(ci);
        }

        fn import(&mut self, text: &str) {
            match postman::import(text) {
                Ok((c, left_out)) => {
                    let (name, count) = (c.name.clone(), c.requests.len());
                    let ci = self.add(c);
                    self.open = (count > 0).then_some((ci, 0));
                    self.answer = None;
                    let mut said = format!("Imported {count} request{} from {name}.", if count == 1 { "" } else { "s" });
                    if !left_out.is_empty() {
                        said += &format!(" Left out, as this extension has no place for them: {}.", left_out.join(", "));
                    }
                    self.notice = Some((said, false));
                }
                Err(e) => self.notice = Some((format!("Could not import: {e}"), true)),
            }
        }

        /// The form's fields into the open request, kept, then sent.
        fn send(&mut self, form: &str) {
            let Some((ci, ri)) = self.open else { return };
            let v: serde_json::Value = serde_json::from_str(form).unwrap_or_default();
            let field = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
            {
                let r = &mut self.collections[ci].1.requests[ri];
                let name = field("name");
                r.name = if name.trim().is_empty() { r.name.clone() } else { name.trim().to_owned() };
                (r.url, r.headers, r.body) = (field("url").trim().to_owned(), field("headers"), field("body"));
            }
            self.save(ci);
            let (c, r) = (&self.collections[ci].1, &self.collections[ci].1.requests[ri]);
            let fill = |t: &str| model::fill(t, &c.variables);
            let missing = model::unknown(&format!("{} {} {}", r.url, r.headers, r.body), &c.variables);
            if !missing.is_empty() {
                self.tab = "response";
                self.answer = Some(Err(format!("No value for {}. Add it under Collection.", missing.iter().map(|k| format!("{{{{{k}}}}}")).collect::<Vec<_>>().join(", "))));
                return;
            }
            let headers = model::headers(&r.headers).into_iter().filter(|(_, _, sent)| *sent).map(|(name, value, _)| http::Header { name: fill(&name), value: fill(&value) }).collect();
            let request = http::Request { method: r.method.clone(), url: fill(&r.url), headers, body: fill(&r.body) };
            self.tab = "response";
            self.answer = Some(http::send(&request).map(|a| Answer { status: a.status, millis: a.millis, headers: a.headers.into_iter().map(|h| (h.name, h.value)).collect(), body: a.body }));
        }

        fn delete_request(&mut self) {
            let Some((ci, ri)) = self.open else { return };
            let c = &mut self.collections[ci].1;
            c.requests.remove(ri);
            self.open = (!c.requests.is_empty()).then(|| (ci, ri.min(c.requests.len() - 1)));
            self.answer = None;
            self.save(ci);
        }

        fn drop_collection(&mut self, ci: usize) {
            if ci >= self.collections.len() {
                return;
            }
            let (file, c) = self.collections.remove(ci);
            let _ = files::remove(&file);
            if let Err(e) = self.save_list() {
                self.notice = Some((format!("Could not save: {e}"), true));
            }
            self.open = self.collections.iter().position(|(_, c)| !c.requests.is_empty()).map(|c| (c, 0));
            self.answer = None;
            self.notice = Some((format!("Deleted {}.", c.name), false));
        }

        fn view(&self) -> Node {
            let groups = self
                .collections
                .iter()
                .enumerate()
                .map(|(ci, (_, c))| NavGroup {
                    label: c.name.clone(),
                    items: c.requests.iter().enumerate().map(|(ri, r)| NavItem { id: format!("{ci}/{ri}"), label: format!("{}  {}", r.method, r.label()) }).collect(),
                })
                .collect();
            let mut side = vec![Node::row(vec![
                Node::Button { id: "new".into(), label: "New request".into(), primary: true },
                Node::File { id: "import".into(), label: "Import Postman…".into(), read: true },
            ])];
            if self.collections.is_empty() {
                side.push(Node::text("No requests yet.", TextStyle::Muted));
            } else {
                side.push(Node::Nav { id: "open".into(), groups, selected: self.open.map(|(c, r)| format!("{c}/{r}")) });
            }
            let mut main = Vec::new();
            if let Some((text, error)) = &self.notice {
                main.push(Node::text(text.clone(), if *error { TextStyle::Error } else { TextStyle::Muted }));
            }
            match (self.open, self.request()) {
                (Some((ci, _)), Some(r)) => self.editor(&mut main, ci, r),
                _ => main.push(Node::Empty {
                    title: "Send your first request".into(),
                    text: "Make a new request, or import a collection exported from Postman (format v2.1 or v2.0).".into(),
                }),
            }
            if let Some(ci) = self.dropping {
                let name = self.collections.get(ci).map_or("", |(_, c)| c.name.as_str());
                main.push(Node::Confirm { id: "drop".into(), title: format!("Delete {name}?"), text: "Its requests and variables are removed from Portix. Export it first to keep a copy.".into(), confirm: "Delete".into() });
            }
            Node::Split { side, main }
        }

        fn editor(&self, main: &mut Vec<Node>, ci: usize, r: &Request) {
            let c = &self.collections[ci].1;
            main.push(Node::text(format!("{} · {}", c.name, r.label()), TextStyle::Title));
            let answered = match &self.answer {
                Some(Ok(a)) => format!("Response · {}", a.status),
                Some(Err(_)) => "Response · failed".into(),
                None => "Response".into(),
            };
            let tabs = [("request", "Request".to_owned()), ("response", answered), ("headers", "Headers".to_owned()), ("collection", "Collection".to_owned())];
            main.push(Node::Tabs { id: "tab".into(), tabs: tabs.into_iter().map(|(id, label)| Tab { id: id.into(), label }).collect(), selected: Some(self.tab.into()), closable: false, add: None });
            match (self.tab, &self.answer) {
                ("request", _) => {
                    main.push(Node::row(vec![
                        Node::Select { id: "method".into(), label: "Method".into(), options: model::METHODS.map(String::from).to_vec(), selected: Some(r.method.clone()) },
                        Node::Button { id: "delete".into(), label: "Delete request".into(), primary: false },
                    ]));
                    main.push(Node::Form {
                        id: "send".into(),
                        fields: vec![
                            Field { name: "name".into(), label: "Name".into(), value: r.name.clone(), ..Default::default() },
                            Field { name: "url".into(), label: "URL".into(), placeholder: "{{base}}/users".into(), value: r.url.clone(), ..Default::default() },
                            Field { name: "headers".into(), label: "Headers, one Name: value per line (# turns one off)".into(), value: r.headers.clone(), multiline: true, ..Default::default() },
                            Field { name: "body".into(), label: "Body".into(), value: r.body.clone(), multiline: true, ..Default::default() },
                        ],
                        submit: "Send".into(),
                    });
                }
                ("collection", _) => {
                    main.push(Node::Form {
                        id: "collection".into(),
                        fields: vec![
                            Field { name: "name".into(), label: "Name".into(), value: c.name.clone(), ..Default::default() },
                            Field { name: "variables".into(), label: "Variables, one key = value per line, used as {{key}}".into(), value: model::variable_text(&c.variables), multiline: true, ..Default::default() },
                        ],
                        submit: "Save".into(),
                    });
                    main.push(Node::row(vec![
                        Node::Save { id: "export".into(), label: "Export to Postman…".into(), name: postman::file_name(c), content: postman::export(c) },
                        Node::Button { id: "drop-ask".into(), label: "Delete collection".into(), primary: false },
                    ]));
                }
                (_, None) => main.push(Node::text("Send the request to see its answer here.", TextStyle::Muted)),
                (_, Some(Err(e))) => main.push(Node::text(e.clone(), TextStyle::Error)),
                ("headers", Some(Ok(a))) => {
                    let rows = a.headers.iter().enumerate().map(|(i, (n, v))| Row { id: i.to_string(), cells: vec![n.clone(), v.clone()], status: None }).collect();
                    main.push(Node::Table { id: "headers".into(), columns: vec!["Header".into(), "Value".into()], rows, selected: None, search: None, checked: None, copy: true });
                }
                (_, Some(Ok(a))) => {
                    let status = format!("{} {} · {} ms · {}", a.status, model::reason(a.status), a.millis, model::size(a.body.len()));
                    main.push(Node::text(status, if a.status >= 400 { TextStyle::Error } else { TextStyle::Title }));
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
            }
        }

        fn event(&mut self, id: &str, value: &str) {
            if id != "drop" {
                self.notice = None;
            }
            match id {
                "new" => self.new_request(),
                "import" => self.import(value),
                "open" => {
                    let mut parts = value.split('/').map(|p| p.parse::<usize>().ok());
                    if let (Some(Some(ci)), Some(Some(ri))) = (parts.next(), parts.next()) {
                        self.open = Some((ci, ri));
                        self.answer = None;
                        self.tab = "request";
                    }
                }
                "method" => {
                    if let Some((ci, ri)) = self.open {
                        self.collections[ci].1.requests[ri].method = value.to_owned();
                        self.save(ci);
                    }
                }
                "send" => self.send(value),
                "tab" => {
                    self.tab = match value {
                        "response" => "response",
                        "headers" => "headers",
                        "collection" => "collection",
                        _ => "request",
                    }
                }
                "delete" => self.delete_request(),
                "collection" => {
                    let Some((ci, _)) = self.open else { return };
                    let v: serde_json::Value = serde_json::from_str(value).unwrap_or_default();
                    let c = &mut self.collections[ci].1;
                    if let Some(name) = v["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
                        c.name = name.to_owned();
                    }
                    c.variables = model::variables(v["variables"].as_str().unwrap_or_default());
                    self.save(ci);
                    self.notice = Some(("Saved.".into(), false));
                }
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
