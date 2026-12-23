// The glue to Portix only exists in the WebAssembly build; tests run the rest natively.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
//! API Client for Portix: requests kept in collections, sent through
//! Portix's `http`, and collections imported from and exported to Postman.

pub mod amqp;
pub mod kafka;
pub mod auth;
pub mod cookies;
pub mod curl;
pub mod disk;
pub mod export;
pub mod graphql;
pub mod grpc;
pub mod import;
pub mod model;
pub mod mqtt;
pub mod postman;
pub mod script;
pub mod snippet;
pub mod socketio;

/// Whether keys read as ⌘: the host does not say the platform, so a home
/// like Windows' (C:\…) or Linux's (/home, /root) means Ctrl, the rest a Mac.
pub fn mac_home(home: &str) -> bool {
    !(home.contains('\\') || home.get(1..2) == Some(":") || home.starts_with("/home/") || home == "/root" || home.starts_with("/root/"))
}

#[cfg(target_arch = "wasm32")]
mod glue {
    use std::cell::RefCell;

    use portix_extension::guest::portix::extension::{files, folders, grpc as rpc, host, http, secrets, storage, streams};
    use portix_extension::guest::{Guest, export_extension};
    use portix_extension::ui::{Direction, Field, Hover, Key, Node, Pair, Pick, Place, Row, SelectAction, Status, Style, Tab, TextSize, TextStyle, Token, TreeItem};

    use crate::model::{self, Auth, BodyMode, Collection, Environment, Folder, Kind, Kv, OAuth2, Request};
    use std::collections::HashMap;

    use crate::{auth, cookies, curl, disk, export, graphql, grpc, import, postman, script, snippet};

    /// The folder of each collection, in the order shown; a `cN.json` from before folders is moved into one.
    const KEY: &str = "collections";
    /// The environment picker's choice for none.
    const NO_ENV: &str = "No env";
    /// The environments' private file, and the name of the one in use.
    const ENVS: &str = "environments.json";
    const ENV: &str = "environment";
    /// Where the response goes, as last moved: "below" the request, or beside it.
    const PLACE: &str = "response-place";
    /// "hidden" while the sidebar is hidden, kept between runs.
    const SIDEBAR: &str = "sidebar";
    /// The language Code snippet shows, kept between runs.
    const LANG: &str = "snippet-lang";
    /// The tree's collections, folders and requests closed, by where they are rather than their place in the list.
    const FOLDS: &str = "closed";
    /// The requests sent, newest first, and how many are kept.
    const HISTORY: &str = "history.json";
    const HISTORY_MAX: usize = 100;
    /// The cookie jar's private file.
    const JAR: &str = "cookies.json";
    /// Changes to saved requests not saved yet, so quitting Portix does not lose them.
    const UNSAVED: &str = "unsaved.json";
    /// For each collection folder outside Portix's own: the SHA-256 of each script trusted to run.
    const TRUSTED: &str = "trusted-scripts";
    /// The most of an answer's body shown; the rest is cut.
    const SHOWN: usize = 1 << 20;
    /// The most of a body put in the page to save or preview, in base64 a third more:
    /// the page Portix draws holds at most 4 MB.
    // ponytail: a host-kept copy of the body would lift this.
    const PASSED: usize = 1 << 20;
    /// The body kinds as their radios say them, in Postman's words.
    /// The body radios, as Postman shows them; raw has a language beside it.
    const BODY_CHOICES: [&str; 5] = ["none", "form-data", "x-www-form-urlencoded", "raw", "binary"];

    #[derive(Default)]
    struct Answer {
        /// The address it was asked of, with the variables filled in.
        url: String,
        status: u16,
        millis: u32,
        /// The same time to the nanosecond, from Portix; 0 where only `millis` is known (gRPC).
        nanos: u64,
        headers: Vec<(String, String)>,
        body: String,
        /// The bytes as they came, when they are not text (an image, a PDF).
        raw: Vec<u8>,
        /// What the post-response scripts recorded.
        tests: Vec<script::Test>,
        /// gRPC's grpc-status, shown in place of the HTTP status.
        grpc: Option<u32>,
        /// The HTTP version it came over, as HTTP/2; empty where not known.
        version: String,
    }

    impl Answer {
        /// How long it took, to the nanosecond where Portix said.
        fn took(&self) -> String {
            model::took_ns(if self.nanos > 0 { self.nanos } else { u64::from(self.millis) * 1_000_000 })
        }
    }

    /// What an open tab shows.
    #[derive(Clone, Copy, PartialEq)]
    enum Open {
        Request(usize, usize),
        Settings(usize),
        /// A folder's scripts: collection, then its index in `folders`.
        Folder(usize, usize),
        /// A saved response: collection, request, then its index in `examples`.
        Example(usize, usize, usize),
        Environment(usize),
        /// A request from the tab strip's +, in no collection until it is saved.
        Draft(usize),
        /// The collection runner's results.
        Runner,
    }

    /// A run of a collection's or a folder's requests, one after another.
    struct Run {
        ci: usize,
        folder: Vec<String>,
        /// The requests to send, in the tree's order.
        order: Vec<usize>,
        ran: Vec<Ran>,
        running: bool,
        /// The request going out now and when it left, while the page goes on.
        going: Option<(usize, std::time::Instant)>,
    }

    /// One request of a run, as it went.
    struct Ran {
        ri: usize,
        name: String,
        status: Result<u16, String>,
        nanos: u64,
        tests: Vec<script::Test>,
    }

    /// A WebSocket's or event stream's connection, and what went each way.
    #[derive(Default)]
    struct Live {
        /// Set while connected.
        id: Option<u32>,
        /// Whether the handshake is done: an "open" line came. Till then it is connecting.
        ready: bool,
        /// (kind, nanoseconds since connecting, text), oldest first; "sent" for ours.
        lines: Vec<(String, u64, String)>,
        /// When connecting began, for the time of what we send.
        started: Option<std::time::Instant>,
        /// For Socket.IO: the namespace, and the ack id of the next event sent.
        sio: Option<(String, u32)>,
        /// For MQTT: what the broker sent that is not a whole packet yet, and more.
        mqtt: Option<Mqtt>,
        /// For AMQP: the session, and when we last sent, for its heartbeat.
        amqp: Option<(crate::amqp::Session, std::time::Instant)>,
        kafka: Option<crate::kafka::Session>,
    }

    struct Mqtt {
        buf: Vec<u8>,
        /// The topic filters subscribed to on connecting, and the last SUBSCRIBE's.
        filters: Vec<String>,
        /// When we last sent, for the keep-alive ping.
        last: std::time::Instant,
        next_id: u16,
        /// Seconds the broker waits on a quiet client, as CONNECT said; 0 for no pings.
        keep_alive: u16,
    }

    fn b64(bytes: &[u8]) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// The topic filters typed, one a line.
    fn filters(text: &str) -> Vec<String> {
        text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
    }

    impl Live {
        fn ns(&self) -> u64 {
            self.started.map_or(0, |t| u64::try_from(t.elapsed().as_nanos()).unwrap_or(u64::MAX))
        }

        fn end(&mut self, why: &str) {
            if let Some(id) = self.id.take() {
                // MQTT says goodbye, so the broker does not publish the last will.
                if self.mqtt.is_some() && self.ready {
                    let _ = streams::send(id, &b64(&crate::mqtt::DISCONNECT));
                }
                streams::close(id);
                let at = self.ns();
                self.lines.push(("close".into(), at, why.into()));
            }
        }
    }

    impl Drop for Live {
        fn drop(&mut self) {
            if let Some(id) = self.id {
                streams::close(id);
            }
        }
    }

    /// The most lines a connection keeps; older ones go.
    const LINES_MAX: usize = 500;

    /// The Save request dialog for a draft.
    struct Saving {
        draft: usize,
        name: String,
        filter: String,
        /// The collection and the folder in it picked to save to.
        at: Option<(usize, Vec<String>)>,
        /// Asked for on closing its tab: the tab closes once saved.
        close: bool,
        /// Asked for by Save as example on a draft: its answer becomes an example once saved.
        example: bool,
    }

    /// What a scripted send keeps for its answer: the post-response scripts
    /// and what they run with, as `scripted_send` runs them.
    struct Post {
        scripts: Vec<String>,
        variables: Vec<Kv>,
        request: script::Sent,
        ctx: script::Ctx,
        /// The collection's variables before the scripts, to tell what they changed.
        before: Vec<Kv>,
    }

    struct State {
        loaded: bool,
        /// The response under the request rather than beside it.
        below: bool,
        /// The sidebar of collections, environments and history is hidden.
        hide_side: bool,
        /// The sidebar's width as Portix last sent it, 240 until a drag says otherwise.
        side_width: f32,
        /// (folder, collection), in the order shown.
        collections: Vec<(String, Collection)>,
        /// The files last read or written in each collection's folder, so a save writes only what changed.
        disk: std::collections::BTreeMap<String, Vec<(String, String)>>,
        /// The extension's own folder, where collections go until moved to one of the user's.
        home: String,
        /// Folders in the list that could not be read this time: kept in it, with their secrets.
        missing: Vec<String>,
        /// The open tabs, each with the last answer of its request.
        tabs: Vec<(Open, Option<Result<Answer, String>>)>,
        /// Tabs closed this session with their labels, most recent first, to reopen.
        closed: Vec<(Open, String)>,
        active: Option<usize>,
        /// The request's tab: params, body, headers, auth, scripts, query or variables.
        tab: &'static str,
        /// The answer's tab: body or headers.
        answer_tab: &'static str,
        notice: Option<(String, bool)>,
        /// The collection asked about before it is deleted.
        dropping: Option<usize>,
        /// A collection just imported with scripts, asked about before they run.
        vetting: Option<usize>,
        /// A collection in a folder of the user's whose scripts are asked about before they run.
        trusting: Option<usize>,
        /// `TRUSTED`, by folder.
        trusted: HashMap<String, Vec<String>>,
        /// The collection whose Share dialog is open.
        sharing: Option<usize>,
        /// The format the Share dialog exports in, one of `export::FORMATS`' labels.
        share_format: &'static str,
        /// Whether the open request's Code snippet dialog shows, and in what language.
        coding: bool,
        code_lang: String,
        /// The same for a gRPC call, which has languages of its own.
        /// The request asked about before it is deleted.
        dropping_request: Option<(usize, usize)>,
        /// The tree item (request or collection) whose name is being edited in its line, picked from its menu; it is not opened for that.
        renaming: Option<String>,
        /// The + menu's choices are showing.
        adding: bool,
        /// Requests not saved yet, kept only while Portix runs.
        drafts: Collection,
        saving: Option<Saving>,
        /// The raw body's languages are showing.
        picking_lang: bool,
        picking_status: bool,
        /// The collection page's tab: overview, auth, variables or scripts.
        collection_tab: &'static str,
        /// A copied request, collection or folder.
        clip: Option<Clip>,
        /// The Scripts tab's script: pre or post.
        script_phase: &'static str,
        environments: Vec<Environment>,
        /// The name of the one in use; empty for none.
        environment: String,
        /// The environment asked about before it is deleted.
        dropping_env: Option<usize>,
        /// Tabs being closed with changes not saved, asked about one by one.
        closing: Vec<Open>,
        /// Saved requests changed since they were saved, as Postman keeps them: Save or Cmd+S writes them.
        work: Vec<(Open, Request)>,
        /// What a copy button just copied, so it shows a check until the next click.
        copied: Option<String>,
        /// Requests going out while the page goes on: the tab, Portix's id for it, and what reads and keeps its answer.
        /// Requests going out: their tab, the host's id, what went, the request as
        /// it was kept, and when it left, for the time it has taken so far.
        sending: Vec<(Open, u32, Prepared, Request, std::time::Instant, Option<Post>)>,
        /// The last run, going on or done.
        run: Option<Run>,
        /// GraphQL schemas fetched this session, by the address asked.
        schemas: HashMap<String, Result<graphql::Schema, String>>,
        /// gRPC schemas this session, by where they came from.
        pools: HashMap<String, Result<prost_reflect::DescriptorPool, String>>,
        /// WebSockets and event streams, by the tab they belong to.
        live: Vec<(Open, Live)>,
        /// The + menu's Request shows its kinds.
        requesting: bool,
        /// The sidebar's Collections, Environments and History sections that are closed.
        folded: [bool; 3],
        /// The tree's branches closed, as `fold_key` names them; all others are open.
        shut: std::collections::BTreeSet<String>,
        /// The requests sent, newest first.
        history: Vec<model::Sent>,
        /// Cookies the answers set, sent back with later requests.
        jar: Vec<cookies::Cookie>,
        /// The sidebar's search: requests by name or URL, folders, collections and environments by name.
        find: String,
        /// The secret variables' values as last put in the keychain, by key.
        kept: Vec<(String, String)>,
    }

    /// Unix seconds.
    fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    /// How long ago `at` was, or until when it lasts, in a word or two.
    fn span(secs: u64) -> String {
        match secs {
            0..=59 => format!("{secs} s"),
            60..=3599 => format!("{} min", secs / 60),
            3600..=86_399 => format!("{} h", secs / 3600),
            _ => format!("{} d", secs / 86_400),
        }
    }

    /// A history group for something sent `secs` ago. Spans, not calendar
    /// days: the extension does not know the time zone.
    fn ago(secs: u64) -> &'static str {
        match secs {
            0..=3599 => "Last hour",
            3600..=86_399 => "Last 24 hours",
            86_400..=604_799 => "Last 7 days",
            _ => "Older",
        }
    }

    /// A small square button holding one icon, with a tooltip.
    fn icon_button(click: &str, icon: &str, tip: &str, pick: Option<Pick>) -> Node {
        Node::Box {
            style: Style { padding_x: 5., padding_y: 5., radius: 5., hover: Some(Hover { background: Some(Token::SurfaceCard), text_color: None }), ..Style::default() },
            children: vec![Node::Icon { name: icon.into(), color: Some(Token::Muted), size: Some(16.) }],
            click: Some(click.into()),
            value: String::new(),
            copy: None,
            tip: Some(tip.into()),
            keys: vec![],
            pick,
        }
    }

    /// A quiet text action that shows its hover on pointing at it.
    fn link(label: &str, id: &str) -> Node {
        let style = Style { padding_x: 6., padding_y: 2., radius: 4., text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() };
        bx(style, vec![label_node(label)], Some(id), "")
    }

    /// An icon button in an outline box, the height of the buttons beside it.
    fn framed(icon: &str, id: &str, tip: &str, on: bool) -> Node {
        Node::Box {
            style: Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Center), width: Some(28.), height: Some(28.), radius: 6., border: Some(Token::Border), background: on.then_some(Token::Selected), hover: Some(Hover { background: Some(Token::SurfaceCard), text_color: None }), ..Style::default() },
            children: vec![Node::Icon { name: icon.into(), color: Some(Token::Text), size: Some(16.) }],
            click: Some(id.into()),
            value: String::new(),
            copy: None,
            tip: Some(tip.into()),
            keys: vec![],
            pick: None,
        }
    }

    /// Nothing open: what to do, the ways to start with their keys, and a request of each kind.
    /// `fresh` is before any collection, when the first request is still to be made.
    fn start_page(mac: bool, side_hidden: bool, fresh: bool) -> Node {
        let row = Style { direction: Direction::Row, align: Some(Place::Center), ..Style::default() };
        let small = |t: &str, color: Token| Node::Label { text: t.into(), style: Style { text_size: Some(TextSize::Xs), text_color: Some(color), ..Style::default() }, marks: vec![] };
        let cap = |k: &str| bx(Style { padding_x: 4., padding_y: 1., radius: 3., min_width: Some(18.), justify: Some(Place::Center), background: Some(Token::SurfaceCard), border: Some(Token::Border), ..row.clone() }, vec![small(k, Token::Muted)], None, "");
        let line = Style { gap: 12., padding_x: 8., padding_y: 3., min_height: Some(30.), radius: 5., justify: Some(Place::Between), full_width: true, text_color: Some(Token::Muted), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..row.clone() };
        // A shortcut by its key and the modifier with ⌘ or Ctrl ("", "shift" or "alt"), drawn as
        // the platform names it. Not Shift+N: the Mac's menus take it for New Profile's ⌘N.
        // `bound` puts the keys on the line itself, for a shortcut not on the page already;
        // on a line that picks a file, its keys open the dialog (Portix 0.1.23 and later).
        let action = |id: &str, label: &str, key: Option<(&str, &str)>, bound: bool, pick: Option<Pick>, tip: Option<&str>| {
            let caps = key.map(|(with, k)| {
                let mut caps = vec![cap(if mac { "\u{2318}" } else { "Ctrl" })];
                match with {
                    "shift" => caps.push(cap(if mac { "\u{21e7}" } else { "Shift" })),
                    "alt" => caps.push(cap(if mac { "\u{2325}" } else { "Alt" })),
                    _ => {}
                }
                caps.push(cap(&k.to_uppercase()));
                bx(Style { gap: 3., ..row.clone() }, caps, None, "")
            });
            let text = Node::Label { text: label.into(), style: Style { text_size: Some(TextSize::Sm), ..Style::default() }, marks: vec![] };
            let mut node = bx(line.clone(), std::iter::once(text).chain(caps).collect(), Some(id), "");
            if let Node::Box { pick: p, tip: t, keys, .. } = &mut node {
                *p = pick;
                *t = tip.map(str::to_owned);
                if let Some((with, k)) = key.filter(|_| bound) {
                    *keys = shortcut(with, k).into_iter().map(|keys| Key { keys, event: id.into() }).collect();
                }
            }
            node
        };
        let actions = vec![
            action("open-add", "New request", Some(("", "t")), false, None, None),
            action("new-collection", "New collection", Some(("alt", "n")), false, None, None),
            action("import", "Import", Some(("", "o")), true, Some(Pick::Text), Some("A collection (Postman, Insomnia, Bruno, OpenAPI) or a Postman environment")),
            action("collection-open", "Open collection folder", Some(("shift", "o")), true, Some(Pick::Folder), Some("A collection kept in a folder of yours, as a team keeps one in git")),
            action("sidebar-toggle", if side_hidden { "Show sidebar" } else { "Hide sidebar" }, Some(("", "b")), false, None, None),
        ];
        // Each kind by its icon in its colour and its name, so none is a guess.
        let chip = |id: &str, icon: &str, tone: Token, label: &str| {
            let text = Node::Label { text: label.into(), style: Style { text_size: Some(TextSize::Xs), ..Style::default() }, marks: vec![] };
            let style = Style { gap: 4., padding_x: 7., padding_y: 2., radius: 5., border: Some(Token::Border), text_color: Some(Token::Muted), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..row.clone() };
            let mut node = bx(style, vec![Node::Icon { name: icon.into(), color: Some(tone), size: Some(11.) }, text], Some(id), "");
            if let Node::Box { tip, .. } = &mut node {
                *tip = Some(format!("New {label} request"));
            }
            node
        };
        let kinds = vec![
            chip("new-http", "public", Token::Accent, "HTTP"),
            chip("new-graphql", "graphql", Token::Amber, "GraphQL"),
            chip("new-ws", "cable", Token::Accent, "WebSocket"),
            chip("new-sse", "rss_feed", Token::Amber, "Event stream"),
            chip("new-grpc", "hub", Token::Accent, "gRPC"),
            chip("new-socketio", "share", Token::Amber, "Socket.IO"),
            chip("new-mqtt", "cloud", Token::Accent, "MQTT"),
            chip("new-amqp", "dns", Token::Amber, "RabbitMQ"),
            chip("new-kafka", "layers", Token::Accent, "Kafka"),
        ];
        let (title, about) = if fresh {
            ("Send your first request", "Start a request, or bring your collections from Postman, Insomnia, Bruno or OpenAPI.")
        } else {
            ("No request open", "Pick one in the sidebar, or start something new.")
        };
        let about = small(about, Token::Muted);
        let heading = bx(Style { gap: 6., align: Some(Place::Center), max_width: Some(360.), ..Style::default() }, vec![Node::Label { text: title.into(), style: Style { text_size: Some(TextSize::Sm), bold: true, text_color: Some(Token::Text), ..Style::default() }, marks: vec![] }, about], None, "");
        let kinds = bx(Style { gap: 8., align: Some(Place::Center), ..Style::default() }, vec![small("Or start one by kind", Token::Muted), bx(Style { gap: 6., wrap: true, justify: Some(Place::Center), max_width: Some(760.), ..row.clone() }, kinds, None, "")], None, "");
        bx(
            Style { grow: true, full_width: true, gap: 18., align: Some(Place::Center), justify: Some(Place::Center), ..Style::default() },
            vec![
                heading,
                bx(Style { width: Some(260.), gap: 1., ..Style::default() }, actions, None, ""),
                kinds,
            ],
            None,
            "",
        )
    }

    /// A key with ⌘ and with Ctrl, and `with` ("", "shift" or "alt"), as Portix spells a
    /// keystroke: Ctrl, then Alt, then ⌘, then Shift.
    fn shortcut(with: &str, key: &str) -> [String; 2] {
        match with {
            "shift" => [format!("cmd-shift-{key}"), format!("ctrl-shift-{key}")],
            "alt" => [format!("alt-cmd-{key}"), format!("ctrl-alt-{key}")],
            _ => [format!("cmd-{key}"), format!("ctrl-{key}")],
        }
    }

    fn label_node(text: &str) -> Node {
        Node::Label { text: text.into(), style: Style::default(), marks: vec![] }
    }

    /// A primitive box; with `click`, clicking it sends that event with `value`.
    /// `node`, a box, sending `event` on `keys`.
    fn keyed(mut node: Node, keys: &str, event: &str) -> Node {
        if let Node::Box { keys: k, .. } = &mut node {
            k.push(Key { keys: keys.into(), event: event.into() });
        }
        node
    }

    /// A collection's folder in the list, not a `cN.json` from before folders.
    fn is_folder(name: &str) -> bool {
        name.contains('/') || name.contains('\\')
    }

    /// A folder's own name, never the path above it.
    fn folder_name(dir: &str) -> &str {
        dir.rsplit(['/', '\\']).next().unwrap_or(dir)
    }

    /// The keychain keys of the collection in `dir` start with this.
    fn scope(dir: &str) -> String {
        format!("c/{}", disk::tag(dir))
    }

    /// Secret values come from the keychain; the files hold their names only.
    fn fill_secrets(scope: &str, vars: &mut [Kv]) {
        for v in vars.iter_mut().filter(|v| v.secret) {
            v.value = secrets::get(&format!("{scope}/{}", v.key)).ok().flatten().unwrap_or_default();
        }
    }

    fn at(dir: &str, rel: &str) -> String {
        if rel.is_empty() { dir.into() } else { format!("{dir}/{rel}") }
    }

    /// The JSON files under `dir` by their path in it, and how many could not be read;
    /// hidden ones (such as `.git`) are passed over.
    fn read_tree(dir: &str) -> Result<(Vec<(String, String)>, usize), String> {
        let (mut out, mut unread, mut todo) = (Vec::new(), 0, vec![String::new()]);
        while let Some(rel) = todo.pop() {
            for e in folders::entries(&at(dir, &rel))?.ok_or("The folder is gone.")?.into_iter().filter(|e| !e.name.starts_with('.')) {
                let path = if rel.is_empty() { e.name.clone() } else { format!("{rel}/{}", e.name) };
                if e.dir {
                    if path.matches('/').count() < 16 {
                        todo.push(path);
                    }
                } else if e.name.ends_with(".json") {
                    match folders::read(&at(dir, &path)) {
                        Ok(Some(t)) => out.push((path, t)),
                        Ok(None) => {}
                        Err(_) => unread += 1,
                    }
                }
            }
        }
        out.sort();
        Ok((out, unread))
    }

    /// Writes the files of `new` that `old` does not hold as they are, then removes
    /// the ones of `old` no longer in it, and the folders that leaves empty.
    fn write_tree(dir: &str, old: &[(String, String)], new: &[(String, String)]) -> Result<(), String> {
        for (p, t) in new.iter().filter(|f| !old.contains(f)) {
            folders::write(&at(dir, p), t)?;
        }
        // Some systems take Get.json and get.json as one file: a rename of the case keeps it.
        let now: Vec<String> = new.iter().map(|(p, _)| p.to_lowercase()).collect();
        let mut emptied = Vec::new();
        for (p, _) in old.iter().filter(|(p, _)| !now.contains(&p.to_lowercase())) {
            folders::remove(&at(dir, p))?;
            let mut d = p.as_str();
            while let Some((up, _)) = d.rsplit_once('/') {
                emptied.push(up.to_owned());
                d = up;
            }
        }
        emptied.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        emptied.dedup();
        for d in emptied.into_iter().filter(|d| !now.iter().any(|p| p.starts_with(&format!("{}/", d.to_lowercase())))) {
            if folders::entries(&at(dir, &d)).ok().flatten().is_some_and(|e| e.is_empty()) {
                let _ = folders::remove(&at(dir, &d));
            }
        }
        Ok(())
    }

    /// A request still going out: how long so far, in the middle of the pane,
    /// counting up while the page is drawn again. The Send button stops it.
    fn sending_pane(so_far: std::time::Duration) -> Vec<Node> {
        let quiet = Style { text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() };
        let time = Node::Label { text: model::took_ns(u64::try_from(so_far.as_nanos()).unwrap_or(u64::MAX)), style: Style { text_size: Some(TextSize::Base), bold: true, ..Style::default() }, marks: vec![] };
        vec![head(vec![], vec![]), middle(vec![Node::Label { text: "Sending request\u{2026}".into(), style: quiet, marks: vec![] }, time])]
    }

    /// What stands in the pane's middle while there is no response to show.
    fn middle(children: Vec<Node>) -> Node {
        bx(Style { align: Some(Place::Center), justify: Some(Place::Center), gap: 6., grow: true, full_width: true, padding_y: 96., ..Style::default() }, children, None, "")
    }

    /// A status as an outlined pill in its colour, quieter than a filled one.
    fn badge(tone: Token) -> Style {
        Style { padding_x: 6., padding_y: 0., radius: 8., border: Some(tone), text_color: Some(tone), text_size: Some(TextSize::Xs), bold: true, ..Style::default() }
    }

    /// The pane's top line, the same while sending and once answered so nothing
    /// jumps: the title, what came back, then its actions right after it.
    fn head(status: Vec<Node>, actions: Vec<Node>) -> Node {
        let row = Style { direction: Direction::Row, align: Some(Place::Start), gap: 8., full_width: true, ..Style::default() };
        let title = Node::Label { text: "Response".into(), style: Style { text_size: Some(TextSize::Sm), bold: true, ..Style::default() }, marks: vec![] };
        // One line that, in a narrow pane, goes onto more lines left to right: the time,
        // the size and the actions then sit together under the title, none left alone.
        let rest = bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., wrap: true, grow: true, min_width: Some(0.), ..Style::default() }, std::iter::once(title).chain(status).chain(actions).collect(), None, "");
        // Clear of the pane's handle at the right.
        let handle = bx(Style { width: Some(24.), min_width: Some(24.), ..Style::default() }, vec![], None, "");
        bx(row, vec![rest, handle], None, "")
    }

    /// Why a send got no answer, as a card: a mark, a heading, then the reason.
    fn failed(why: &str) -> Node {
        let card = Style { direction: Direction::Row, align: Some(Place::Start), gap: 10., padding_x: 14., padding_y: 12., radius: 6., border: Some(Token::Border), background: Some(Token::SurfaceCard), ..Style::default() };
        let heading = Node::Label { text: "Could not get a response".into(), style: Style { text_size: Some(TextSize::Sm), bold: true, ..Style::default() }, marks: vec![] };
        let reason = Node::Label { text: why.into(), style: Style { text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] };
        bx(card, vec![Node::Icon { name: "close".into(), color: Some(Token::Danger), size: Some(16.) }, bx(Style { gap: 4., grow: true, ..Style::default() }, vec![heading, reason], None, "")], None, "")
    }

    fn bx(style: Style, children: Vec<Node>, click: Option<&str>, value: &str) -> Node {
        Node::Box { style, children, click: click.map(str::to_owned), value: value.into(), copy: None, tip: None, keys: vec![], pick: None }
    }

    /// The raw body's language as a link with a caret, as Postman shows it beside the radios.
    /// The colour of a status's class.
    fn tone(status: u16) -> Token {
        match status {
            100..=199 => Token::Muted,
            200..=299 => Token::Accent,
            300..=399 => Token::Amber,
            _ => Token::Danger,
        }
    }

    /// A dialog's button: the primary one filled, the other outlined.
    fn dialog_button(id: &str, t: &str, primary: bool, enabled: bool) -> Node {
        bx(
            Style { padding_x: 14., padding_y: 6., radius: 6., text_size: Some(TextSize::Sm), bold: primary, border: (!primary).then_some(Token::Border), background: (primary && enabled).then_some(Token::Accent), text_color: Some(if !enabled { Token::Muted } else if primary { Token::Bg } else { Token::Text }), hover: enabled.then_some(Hover { background: Some(if primary { Token::Accent } else { Token::SurfaceCard }), text_color: None }), ..Style::default() },
            vec![label_node(t)],
            enabled.then_some(id),
            "",
        )
    }

    /// A dialog's card with its title and a close button at the top.
    fn dialog_card(title: &str, cancel: &str, body: Vec<Node>) -> Node {
        let head = bx(Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Between), ..Style::default() }, vec![
            Node::Label { text: title.into(), style: Style { text_size: Some(TextSize::Base), bold: true, ..Style::default() }, marks: vec![] },
            bx(Style { padding_x: 4., padding_y: 4., radius: 4., hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() }, vec![Node::Icon { name: "close".into(), color: Some(Token::Muted), size: Some(16.) }], Some(cancel), ""),
        ], None, "");
        bx(Style { width: Some(520.), gap: 14., padding_x: 20., padding_y: 18., radius: 10., background: Some(Token::SurfaceCard), border: Some(Token::Border), ..Style::default() }, std::iter::once(head).chain(body).collect(), None, "")
    }

    /// An empty cover over its column, under an open menu: a click on it only shuts the menu.
    fn click_away() -> Node {
        Node::Box {
            style: Style { absolute: true, top: Some(0.), right: Some(0.), bottom: Some(0.), left: Some(0.), float: true, ..Style::default() },
            children: vec![],
            click: Some("menu-close".into()),
            value: String::new(),
            copy: None,
            tip: None,
            keys: vec![],
            pick: None,
        }
    }

    /// A dialog over the whole page, so nothing behind it takes a click while it is open; Escape sends `cancel`.
    fn overlay(card: Node, cancel: &str) -> Node {
        Node::Box {
            style: Style { absolute: true, top: Some(0.), right: Some(0.), bottom: Some(0.), left: Some(0.), float: true, direction: Direction::Row, justify: Some(Place::Center), padding_y: 48., ..Style::default() },
            children: vec![bx(Style::default(), vec![card], None, "")],
            click: None,
            value: String::new(),
            copy: None,
            tip: None,
            keys: vec![Key { keys: "escape".into(), event: cancel.into() }],
            pick: None,
        }
    }

    /// Share: the collection as a file for Postman or another client, with
    /// what it holds and what it gives away.
    fn share_dialog(c: &Collection, format: &str) -> Node {
        // Secret values stay in the keychain.
        let (name, content) = export::file(&c.stored(), format);
        let about = export::FORMATS.iter().find(|f| f.0 == format).map_or("", |f| f.2);
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let mut folders: Vec<&[String]> = c.requests.iter().flat_map(|r| (1..=r.folder.len()).map(|n| &r.folder[..n])).collect();
        folders.sort();
        folders.dedup();
        let mut held = vec![plural(c.requests.len(), "request")];
        if !folders.is_empty() {
            held.push(plural(folders.len(), "folder"));
        }
        if c.script_count() > 0 {
            held.push(plural(c.script_count(), "script"));
        }
        if !c.variables.is_empty() {
            held.push(plural(c.variables.len(), "variable"));
        }
        let quiet = |t: &str| Node::Label { text: t.into(), style: Style { text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] };
        let strong = |t: &str| Node::Label { text: t.into(), style: Style { text_size: Some(TextSize::Sm), bold: true, ..Style::default() }, marks: vec![] };
        let file = bx(
            Style { direction: Direction::Row, gap: 10., padding_x: 12., padding_y: 10., radius: 6., border: Some(Token::Border), background: Some(Token::SurfaceDark), ..Style::default() },
            vec![
                Node::Icon { name: "download".into(), color: Some(Token::Accent), size: Some(18.) },
                bx(Style { gap: 2., grow: true, ..Style::default() }, vec![
                    Node::Label { text: format!("{name} \u{b7} {}", model::size(content.len())), style: Style { text_size: Some(TextSize::Sm), bold: true, ..Style::default() }, marks: vec![] },
                    quiet(about),
                ], None, ""),
            ],
            None,
            "",
        );
        let options = export::FORMATS.iter().map(|f| f.0.to_owned()).collect();
        let mut body = vec![
            quiet(&format!("{}.", held.join(" \u{b7} "))),
            bx(Style { gap: 8., ..Style::default() }, vec![strong("Format"), Node::Choice { id: "share-format".into(), options, selected: Some(format.into()) }], None, ""),
            file,
        ];
        // OpenAPI carries no values of auth or variables but a server's default.
        if c.stored().has_credentials() && format != "OpenAPI" {
            let note = Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., padding_x: 10., padding_y: 8., radius: 6., border: Some(Token::Border), text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() };
            body.push(bx(note, vec![Node::Icon { name: "lock".into(), color: Some(Token::Amber), size: Some(14.) }, bx(Style { grow: true, ..Style::default() }, vec![label_node("Tokens, passwords and variable values go in as they are.")], None, "")], None, ""));
        }
        body.push(bx(Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::End), gap: 8., ..Style::default() }, vec![
            dialog_button("share-cancel", "Cancel", false, true),
            Node::Save { id: "export".into(), label: "Export…".into(), name, content, base64: false, icon: None },
        ], None, ""));
        overlay(dialog_card(&format!("Share {}", c.name), "share-cancel", body), "share-cancel")
    }

    fn lang_picker(lang: &str) -> Node {
        Node::Box {
            style: Style { direction: Direction::Row, align: Some(Place::Center), gap: 2., padding_x: 6., padding_y: 4., radius: 5., text_color: Some(Token::Accent), text_size: Some(TextSize::Sm), bold: true, hover: Some(Hover { background: Some(Token::SurfaceCard), text_color: None }), ..Style::default() },
            children: vec![Node::Label { text: lang.into(), style: Style::default(), marks: vec![] }, Node::Icon { name: "arrow_drop_down".into(), color: Some(Token::Accent), size: Some(16.) }],
            click: Some("lang-menu".into()),
            value: String::new(),
            copy: None,
            tip: Some("Language of the body".into()),
            keys: vec![],
            pick: None,
        }
    }

    /// The languages to pick from, the current one ticked.
    fn lang_menu(lang: &str) -> Node {
        let item = |l: &str| {
            let on = l == lang;
            Node::Box {
                style: Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Between), height: Some(28.), padding_x: 10., radius: 4., text_size: Some(TextSize::Sm), text_color: Some(if on { Token::Text } else { Token::Muted }), bold: on, background: on.then_some(Token::Selected), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() },
                children: std::iter::once(Node::Label { text: l.into(), style: Style::default(), marks: vec![] })
                    .chain(on.then(|| Node::Icon { name: "check".into(), color: Some(Token::Accent), size: Some(14.) }))
                    .collect(),
                click: Some("body-lang".into()),
                value: l.into(),
                copy: None,
                tip: None,
                keys: vec![],
                pick: None,
            }
        };
        bx(Style { gap: 2., padding_x: 4., padding_y: 4., width: Some(150.), absolute: true, top: Some(32.), left: Some(0.), float: true, background: Some(Token::SurfaceCard), border: Some(Token::Border), radius: 6., ..Style::default() }, model::RAW.iter().map(|r| item(r.1)).collect(), None, "")
    }

    /// A sidebar section's heading, like Postman's: a caret and its name in
    /// capitals on a line that opens and closes it.
    fn section(id: &str, label: &str, open: bool) -> Node {
        let style = Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., padding_x: 6., padding_y: 6., radius: 4., hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() };
        // An icon, not a typed triangle: Linux's font has none, and a fallback's is the wrong size.
        let caret = Node::Icon { name: if open { "arrow_drop_down" } else { "arrow_right" }.into(), color: Some(Token::Muted), size: Some(16.) };
        let name = Node::Label { text: label.to_uppercase(), style: Style { text_size: Some(TextSize::Xs), bold: true, text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] };
        bx(style, vec![caret, name], Some(id), "")
    }

    /// A thin line between sections.
    fn rule() -> Node {
        bx(Style { height: Some(1.), full_width: true, background: Some(Token::Border), ..Style::default() }, vec![], None, "")
    }

    /// The sidebar width from which + and import fit beside the filter; narrower,
    /// both go into a ⋯ so the line keeps one row.
    const WIDE_HEAD: f32 = 200.;

    /// The sidebar's top: the filter, then + and import (or, narrow, a ⋯ with both).
    /// It hides by its line, dragged to the left, so it has no button for it.
    /// The menu is as Postman's + is: Request, whose kinds open under it, Collection,
    /// Environment and a collection folder, with Import too when it is the ⋯.
    fn side_head(adding: bool, requesting: bool, find: &str, wide: bool) -> Node {
        let row = Style { direction: Direction::Row, align: Some(Place::Center), ..Style::default() };
        let line = Style { gap: 8., padding_x: 6., padding_y: 4., radius: 4., hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..row.clone() };
        let text = |label: &str| Node::Label { text: label.into(), style: Style { text_size: Some(TextSize::Sm), grow: true, ..Style::default() }, marks: vec![] };
        let item = |id: &str, icon: &str, label: &str, more: Option<&str>| {
            let icon = Node::Icon { name: icon.into(), color: Some(Token::Muted), size: Some(14.) };
            let more = more.map(|m| Node::Icon { name: m.into(), color: Some(Token::Muted), size: Some(14.) });
            bx(line.clone(), [icon, text(label)].into_iter().chain(more).collect(), Some(id), "")
        };
        // A request's kinds, under Request and set in from it.
        // Its icon in its colour, its name, and the tag the tree shows it by.
        let kind = |id: &str, icon: &str, tag: &str, tone: Token, label: &str| {
            let icon = Node::Icon { name: icon.into(), color: Some(tone), size: Some(15.) };
            let tag = Node::Label { text: tag.into(), style: Style { text_size: Some(TextSize::Xs), bold: true, mono: true, text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] };
            // Set in under Request: a gap the width of Request's icon less the line's gap.
            let indent = bx(Style { width: Some(6.), ..Style::default() }, vec![], None, "");
            bx(line.clone(), vec![indent, icon, text(label), tag], Some(id), "")
        };
        let import_tip = "A collection (Postman, Insomnia, Bruno, OpenAPI) or a Postman environment";
        let mut add = if wide { vec![icon_button("new-menu", "add", "New", None), icon_button("import", "download", "Import a collection (Postman, Insomnia, Bruno, OpenAPI) or a Postman environment", Some(Pick::Text))] } else { vec![icon_button("new-menu", "more", "New or import", None)] };
        if adding {
            let mut items = vec![item("new-request-menu", "sync_alt", "Request", Some(if requesting { "arrow_drop_up" } else { "arrow_drop_down" }))];
            if requesting {
                items.extend([
                    kind("new-http", "public", "HTTP", Token::Accent, "HTTP"),
                    kind("new-graphql", "graphql", "GQL", Token::Amber, "GraphQL"),
                    kind("new-ws", "cable", "WS", Token::Accent, "WebSocket"),
                    kind("new-sse", "rss_feed", "SSE", Token::Amber, "Event stream"),
                    kind("new-grpc", "hub", "gRPC", Token::Accent, "gRPC"),
                    kind("new-socketio", "share", "SIO", Token::Amber, "Socket.IO"),
                    kind("new-mqtt", "cloud", "MQTT", Token::Accent, "MQTT"),
                    kind("new-amqp", "dns", "AMQP", Token::Amber, "RabbitMQ"),
                    kind("new-kafka", "layers", "KAFKA", Token::Accent, "Kafka"),
                ]);
            }
            items.extend([item("new-collection", "folder", "Collection", None), item("env-add", "layers", "Environment", None)]);
            // A collection kept in a folder of the user's, as a team keeps one in git.
            let mut open = item("collection-open", "folder", "Open collection folder…", None);
            if let Node::Box { pick, .. } = &mut open {
                *pick = Some(Pick::Folder);
            }
            items.push(open);
            if !wide {
                let mut import = item("import", "download", "Import…", None);
                if let Node::Box { pick, tip, .. } = &mut import {
                    *pick = Some(Pick::Text);
                    *tip = Some(import_tip.into());
                }
                items.push(import);
            }
            // It hangs from the line's left edge over the list: hung from the ⋯ it would
            // cover the app's rail at the narrowest sidebar; this way any spill goes right.
            add.push(bx(Style { padding_x: 4., padding_y: 4., absolute: true, top: Some(38.), left: Some(0.), width: Some(208.), float: true, background: Some(Token::SurfaceCard), border: Some(Token::Border), radius: 6., ..Style::default() }, items, None, ""));
        }
        // The filter fills the line on the left, as Postman's does; the buttons sit on the right.
        let mut filter = vec![
            Node::Icon { name: "filter_list".into(), color: Some(Token::Muted), size: Some(16.) },
            Node::Input { id: "find".into(), value: find.into(), placeholder: "Search".into(), style: Style { grow: true, min_width: Some(0.), ..Style::default() }, change: Some("find".into()), submit: None, multiline: false, bare: true },
        ];
        if !find.is_empty() {
            filter.push(icon_button("find-clear", "close", "Clear (Esc)", None));
        }
        // The input sets its text in by itself: little padding or gap here, so the
        // placeholder fits whole down to the narrowest sidebar.
        let filter = keyed(bx(Style { grow: true, min_width: Some(0.), padding_x: 6., gap: 0., radius: 6., border: Some(Token::Border), background: Some(Token::SurfaceDark), ..row.clone() }, filter, None, ""), "escape", "find-clear");
        bx(Style { gap: 2., padding_y: 4., full_width: true, ..row }, [filter].into_iter().chain(add).collect(), None, "")
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State {
            loaded: false,
            below: false,
            hide_side: false,
            side_width: 240.,
            collections: Vec::new(),
            tabs: Vec::new(),
            closed: Vec::new(),
            active: None,
            tab: "params",
            answer_tab: "body",
            notice: None,
            dropping: None,
            vetting: None,
            trusting: None,
            trusted: HashMap::new(),
            sharing: None,
            share_format: "Postman",
            coding: false,
            code_lang: String::new(),
            dropping_request: None,
            renaming: None,
            adding: false,
            drafts: Collection { name: "Unsaved".into(), auth: Auth::None, ..Default::default() },
            saving: None,
            picking_lang: false,
            picking_status: false,
            collection_tab: "overview",
            script_phase: "pre",
            clip: None,
            environments: Vec::new(),
            environment: String::new(),
            dropping_env: None,
            closing: Vec::new(),
            work: Vec::new(),
            copied: None,
            sending: Vec::new(),
            run: None,
            schemas: HashMap::new(),
            pools: HashMap::new(),
            live: Vec::new(),
            requesting: false,
            folded: [false; 3],
            shut: Default::default(),
            history: Vec::new(),
            jar: Vec::new(),
            find: String::new(),
            kept: Vec::new(),
            disk: Default::default(),
            home: String::new(),
            missing: Vec::new(),
        });
    }

    fn pairs(id: &str, rows: &[Kv], key_label: &str) -> Node {
        let rows = rows.iter().map(|r| Pair { key: r.key.clone(), value: r.value.clone(), on: r.on, secret: None }).collect();
        Node::Pairs { id: id.into(), rows, key_label: key_label.into(), value_label: "Value".into() }
    }

    /// Variables, each with a lock that keeps its value in the keychain.
    fn variable_pairs(id: &str, rows: &[Kv]) -> Node {
        let rows = rows.iter().map(|r| Pair { key: r.key.clone(), value: r.value.clone(), on: r.on, secret: Some(r.secret) }).collect();
        Node::Pairs { id: id.into(), rows, key_label: "Variable".into(), value_label: "Value".into() }
    }

    /// Files that came in by path, from a cURL command or a Postman file:
    /// Portix sends only files chosen in its dialog, so they are asked for again.
    fn choose_again(requests: &[Request]) -> String {
        let names: Vec<&str> = requests.iter().flat_map(|r| r.files.iter().map(|f| f.value.as_str()).chain((!r.file.is_empty()).then_some(r.file.as_str()))).filter(|p| !p.is_empty()).map(model::file_name).collect();
        if names.is_empty() { String::new() } else { format!(" Choose {} again in the Body tab before sending.", names.join(", ")) }
    }

    /// One field sent as `id` on each change. A form's field keeps the focus
    /// where it is when the page is drawn again, as an `Input` does not.
    fn one_field(id: &str, name: &str, value: &str) -> Node {
        Node::Form { id: id.into(), fields: vec![field(name, "", value)], submit: String::new(), inline: true, change: Some(id.into()) }
    }

    fn quiet(text: &str) -> Node {
        Node::Label { text: text.into(), style: Style { text_size: Some(TextSize::Xs), text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] }
    }

    /// A × that sends `click` with `value`.
    fn drop_button(click: &str, value: &str, tip: &str) -> Node {
        Node::Box {
            style: Style { padding_x: 4., padding_y: 4., radius: 4., hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() },
            children: vec![Node::Icon { name: "close".into(), color: Some(Token::Muted), size: Some(14.) }],
            click: Some(click.into()),
            value: value.into(),
            copy: None,
            tip: Some(tip.into()),
            keys: vec![],
            pick: None,
        }
    }

    /// A file's name as a field shows it, read only: its folders name the user.
    fn file_chip(path: &str) -> Node {
        let style = Style { grow: true, direction: Direction::Row, align: Some(Place::Center), height: Some(36.), padding_x: 10., radius: 6., border: Some(Token::Border), mono: true, text_size: Some(TextSize::Sm), ..Style::default() };
        bx(style, vec![label_node(model::file_name(path))], None, "")
    }

    /// form-data's files under its text fields: each a key and the file's name.
    fn file_rows(files: &[Kv]) -> Vec<Node> {
        // Under the fields' Key and Value columns: a gap where their tick boxes are.
        let row = Style { direction: Direction::Row, align: Some(Place::Center), gap: 10., full_width: true, ..Style::default() };
        let tick = || bx(Style { width: Some(17.), ..Style::default() }, vec![], None, "");
        let mut out = vec![bx(Style { padding_y: 4., ..row.clone() }, vec![tick(), quiet("Files, sent after the fields above")], None, "")];
        for (i, f) in files.iter().enumerate() {
            let id = format!("file-key-{i}");
            let key = bx(Style { grow: true, ..Style::default() }, vec![one_field(&id, "key", &f.key)], None, "");
            out.push(bx(row.clone(), vec![tick(), key, file_chip(&f.value), drop_button("file-drop", &i.to_string(), "Leave this file out")], None, ""));
        }
        out.push(bx(row, vec![tick(), Node::File { id: "file-add".into(), label: "Add file".into(), read: false, directory: false }], None, ""));
        out
    }

    /// binary's file, and how it goes.
    fn binary_rows(file: &str) -> Vec<Node> {
        // The handle's room stays at the top right however many lines the rest takes.
        let row = Style { direction: Direction::Row, align: Some(Place::Start), gap: 8., full_width: true, ..Style::default() };
        let chosen = if file.is_empty() { quiet("No file chosen.") } else { file_chip(file) };
        let label = if file.is_empty() { "Choose file" } else { "Change file" };
        vec![
            bx(row, vec![Node::File { id: "binary-file".into(), label: label.into(), read: false, directory: false }, chosen], None, ""),
            quiet("Sent as it is, as application/octet-stream unless a Content-Type header says otherwise. At most 100 MB."),
        ]
    }

    /// The Settings tab: each setting with what it does, as Postman lists them.
    /// A setting: its title and what it does, and the control beside them.
    fn setting(title: &str, about: &str, control: Node) -> Node {
        // Too narrow for both side by side, the control goes under its text rather than squeezing it.
        let text = bx(Style { grow: true, gap: 2., min_width: Some(200.), ..Style::default() }, vec![Node::Label { text: title.into(), style: Style { text_size: Some(TextSize::Sm), ..Style::default() }, marks: vec![] }, quiet(about)], None, "");
        // 240: the floor Portix gives a one-line field.
        let control = bx(Style { width: Some(240.), ..Style::default() }, vec![control], None, "");
        bx(Style { direction: Direction::Row, align: Some(Place::Center), wrap: true, gap: 16., full_width: true, padding_y: 10., ..Style::default() }, vec![text, control], None, "")
    }

    fn on_off(id: &str, on: bool) -> Node {
        Node::Choice { id: id.into(), options: vec!["On".into(), "Off".into()], selected: Some(if on { "On" } else { "Off" }.into()) }
    }

    fn qos_of(choice: &str) -> u8 {
        choice.strip_prefix("QoS ").and_then(|q| q.parse().ok()).unwrap_or(0).min(2)
    }

    fn qos_choice(id: &str, qos: u8) -> Node {
        Node::Select { id: id.into(), label: String::new(), options: vec!["QoS 0".into(), "QoS 1".into(), "QoS 2".into()], selected: Some(format!("QoS {}", qos.min(2))), colors: vec![], search: false, note: String::new(), actions: vec![] }
    }

    /// MQTT's Settings tab: how it connects.
    fn mqtt_settings_rows(m: &model::Mqtt) -> Vec<Node> {
        let keep_alive = m.keep_alive.map_or(String::new(), |k| k.to_string());
        let mut out = vec![
            setting("Client ID", "How the broker knows this client. Empty: a new random one each time.", Node::Form { id: "mqtt-client".into(), fields: vec![Field { placeholder: "portix-…".into(), ..field("mqtt-client", "", &m.client_id) }], submit: String::new(), inline: true, change: Some("mqtt-client".into()) }),
            setting("Keep alive", "Seconds between the pings that keep a quiet connection. Empty is 30; 0 sends none.", Node::Form { id: "mqtt-keep-alive".into(), fields: vec![Field { placeholder: "30".into(), ..field("mqtt-keep-alive", "", &keep_alive) }], submit: String::new(), inline: true, change: Some("mqtt-keep-alive".into()) }),
            setting("Clean session", "Off: the broker keeps this client's subscriptions, and the QoS 1 and 2 messages it missed, for its next connection.", on_off("mqtt-clean", !m.keep_session)),
        ];
        if m.keep_session && m.client_id.trim().is_empty() {
            out.push(Node::text("A kept session needs a client ID: with a random one, the next connection is a new client.", TextStyle::Error));
        }
        out
    }

    /// MQTT's Last Will tab: what the broker publishes should this client drop without a word.
    fn will_rows(m: &model::Mqtt) -> Vec<Node> {
        vec![
            quiet("The broker publishes this for the client if the connection drops without a Disconnect, as when the network goes. Sent on connecting; no topic sends no will."),
            live("mqtt-will", vec![Field { placeholder: "clients/portix/status".into(), ..field("will-topic", "Topic", &m.will_topic) }, Field { multiline: true, wrap: true, code: true, ..field("will-message", "Message, as text or JSON", &m.will_message) }]),
            Node::row(vec![qos_choice("will-qos", m.will_qos), Node::Choice { id: "will-retain".into(), options: vec!["Not retained".into(), "Retained".into()], selected: Some(if m.will_retain { "Retained" } else { "Not retained" }.into()) }]),
        ]
    }

    fn settings_rows(s: &model::Settings, grpc: bool) -> Vec<Node> {
        let item = setting;
        let input = |id: &str, value: String| one_field(id, id, &value);
        let timeout = if s.timeout_ms == 0 { String::new() } else { s.timeout_ms.to_string() };
        let about = if grpc {
            "Milliseconds the server has for the call, at most 600000. A stream ends there with the messages it sent. Empty waits as long as it takes; Cancel stops it."
        } else {
            "Milliseconds to wait for the whole answer, at most 600000. Empty waits as long as it takes; Cancel stops it."
        };
        let mut out = vec![
            item("Request timeout", about, input("timeout", timeout)),
            item("Follow redirects", "Off shows a 3xx answer as it is, with its Location and cookies.", on_off("follow-redirects", s.follow_redirects)),
            item("Verify SSL certificates", "Off accepts any certificate, for a server with its own.", on_off("verify-tls", s.verify_tls)),
            item("Proxy", "An http:// or https:// proxy for this request, as http://proxy.example.com:8080. Empty sends direct.", input("proxy", s.proxy.clone())),
            item("HTTP version", "Auto takes HTTP/2 where the server agrees to it, else HTTP/1.1. HTTP/3 falls back to Auto when the server has none; HTTP/3 only does not, and needs https://. HTTP/2 and HTTP/3 go direct, never through the proxy.", Node::Select { id: "http-version".into(), label: String::new(), options: model::HTTP_VERSIONS.iter().map(|v| (*v).into()).collect(), selected: Some(s.version().into()), colors: vec![], search: false, note: String::new(), actions: vec![] }),
        ];
        if grpc {
            // A gRPC call has no redirects, and Portix dials it direct.
            out.drain(1..2);
            out.truncate(out.len() - 2);
        }
        if !s.verify_tls {
            out.push(Node::text("Certificates are not checked: anyone between you and the server can read and change this request and its answer.", TextStyle::Error));
        }
        out
    }

    fn field(name: &str, label: &str, value: &str) -> Field {
        Field { name: name.into(), label: label.into(), value: value.into(), ..Default::default() }
    }

    /// What a WebSocket or event stream brought, newest first, beside the request.
    fn stream_pane(kind: Kind, live: Option<&Live>) -> Vec<Node> {
        let connecting = live.is_some_and(|l| l.id.is_some() && !l.ready);
        let connected = live.is_some_and(|l| l.id.is_some() && l.ready);
        let pill = Style { padding_x: 6., padding_y: 1., radius: 4., background: Some(if connected { Token::Accent } else { Token::SurfaceCard }), text_color: Some(if connected { Token::Bg } else { Token::Muted }), text_size: Some(TextSize::Sm), bold: true, ..Style::default() };
        let lines = live.map_or(&[][..], |l| &l.lines[..]);
        let state = if connected { "Connected" } else if connecting { "Connecting\u{2026}" } else { "Not connected" };
        let mut head = vec![bx(pill, vec![label_node(state)], None, "")];
        if !lines.is_empty() {
            head.push(link("Clear", "stream-clear"));
        }
        let head = bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., ..Style::default() }, head, None, "");
        // While the handshake goes, as a request's sending: how long so far, in the middle.
        if lines.is_empty()
            && connecting
            && let Some(started) = live.and_then(|l| l.started)
        {
            let quiet = Style { text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() };
            let time = Node::Label { text: model::took_ns(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)), style: Style { text_size: Some(TextSize::Base), bold: true, ..Style::default() }, marks: vec![] };
            return vec![head, middle(vec![Node::Label { text: "Connecting\u{2026}".into(), style: quiet, marks: vec![] }, time])];
        }
        if lines.is_empty() {
            let hint = match kind {
                Kind::Websocket => "Press Connect, then send messages from the Message tab. What comes back shows here.",
                Kind::SocketIo => "Press Connect, then emit events from the Message tab. The server's events show here.",
                Kind::Mqtt => "Press Connect to subscribe to the topics in the Message tab. Messages on them show here.",
                Kind::Amqp => "Press Connect to consume from the queues in the Message tab. Their messages show here.",
                Kind::Kafka => "Press Connect to consume from the topics in the Message tab. Their records show here.",
                _ => "Press Connect to read the server's events here as they come.",
            };
            return vec![head, Node::text(hint, TextStyle::Muted)];
        }
        // One compact line each: what it was, when, and the text; a click copies the text.
        let rows = lines
            .iter()
            .rev()
            .map(|(k, at, text)| {
                let (label, tone) = match k.as_str() {
                    "sent" => ("\u{2191} Sent", Token::Amber),
                    "text" | "event" => ("\u{2193} Received", Token::Accent),
                    "binary" => ("\u{2193} Binary", Token::Accent),
                    "open" => ("Connected", Token::Muted),
                    "ack" => ("\u{2713} Delivered", Token::Muted),
                    "close" => ("Closed", Token::Muted),
                    _ => ("Error", Token::Danger),
                };
                let small = |t: String, width: f32, color: Token, mono: bool| Node::Label { text: t, style: Style { width: Some(width), text_size: Some(TextSize::Xs), text_color: Some(color), mono, ..Style::default() }, marks: vec![] };
                // ponytail: a long message shows its start; the click copies it whole.
                let shown: String = text.chars().take(2000).collect();
                let message = Node::Label { text: shown, style: Style { grow: true, mono: true, text_size: Some(TextSize::Xs), ..Style::default() }, marks: vec![] };
                Node::Box {
                    style: Style { direction: Direction::Row, gap: 10., padding_x: 10., padding_y: 5., full_width: true, hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() },
                    children: vec![small(label.into(), 72., tone, false), small(model::took_ns(*at), 64., Token::Muted, true), message],
                    click: None,
                    value: String::new(),
                    copy: Some(text.clone()),
                    tip: Some("Copy the message".into()),
                    keys: vec![],
                    pick: None,
                }
            })
            .collect();
        let list = Node::Scroll { id: "stream-lines".into(), style: Style { grow: true, full_width: true, border: Some(Token::Border), radius: 6., padding_y: 2., ..Style::default() }, children: rows, lazy: false };
        vec![head, list]
    }

    /// A form whose every keystroke is kept: no button.
    fn live(id: &str, fields: Vec<Field>) -> Node {
        Node::Form { id: id.into(), fields, submit: String::new(), inline: false, change: Some(id.into()) }
    }

    /// Where a gRPC request's schema comes from: its .proto text, or its server.
    fn pool_key(r: &Request) -> String {
        match &r.proto {
            Some(p) => format!("proto\n{p}"),
            None => format!("reflect\n{}", r.url.trim()),
        }
    }

    /// The short tag and its tone shown before a request's name.
    fn tag(r: &Request) -> (&'static str, Option<Status>) {
        match r.kind {
            Kind::Graphql => return ("GQL", None),
            Kind::Websocket => return ("WS", None),
            Kind::Sse => return ("SSE", None),
            Kind::Grpc => return ("gRPC", None),
            Kind::SocketIo => return ("SIO", None),
            Kind::Mqtt => return ("MQTT", None),
            Kind::Amqp => return ("AMQP", None),
            Kind::Kafka => return ("KAFKA", None),
            Kind::Http => {}
        }
        match r.method.as_str() {
            "GET" => ("GET", Some(Status::Ok)),
            "POST" => ("POST", Some(Status::Warning)),
            "PUT" => ("PUT", Some(Status::Warning)),
            "PATCH" => ("PTCH", Some(Status::Warning)),
            "DELETE" => ("DEL", Some(Status::Error)),
            "HEAD" => ("HEAD", None),
            _ => ("OPT", None),
        }
    }

    /// A kind's icon and colour, as the start page's chips have them; none for HTTP, which shows its method.
    fn kind_icon(kind: Kind) -> Option<(&'static str, Token)> {
        Some(match kind {
            Kind::Http => return None,
            Kind::Graphql => ("graphql", Token::Amber),
            Kind::Websocket => ("cable", Token::Accent),
            Kind::Sse => ("rss_feed", Token::Amber),
            Kind::Grpc => ("hub", Token::Accent),
            Kind::SocketIo => ("share", Token::Amber),
            Kind::Mqtt => ("cloud", Token::Accent),
            Kind::Amqp => ("dns", Token::Amber),
            Kind::Kafka => ("layers", Token::Accent),
        })
    }

    /// An HTTP method's own colour, as Postman and Bruno give each one.
    fn method_color(method: &str) -> Token {
        match method {
            "GET" => Token::Accent,
            "POST" => Token::Amber,
            "PUT" => Token::Cyan,
            "PATCH" => Token::Purple,
            "DELETE" => Token::Danger,
            _ => Token::Muted,
        }
    }

    /// The request tabs for a kind of request.
    fn request_tabs(kind: Kind) -> &'static [&'static str] {
        match kind {
            Kind::Http => &["params", "body", "headers", "auth", "scripts", "settings"],
            Kind::Graphql => &["query", "variables", "schema", "headers", "auth", "scripts", "settings"],
            Kind::Websocket => &["message", "params", "headers", "auth"],
            Kind::Sse => &["params", "headers", "auth"],
            Kind::SocketIo => &["message", "params", "headers", "auth"],
            Kind::Mqtt => &["message", "will", "auth", "settings"],
            Kind::Amqp => &["message", "auth"],
            Kind::Kafka => &["message", "headers", "auth"],
            Kind::Grpc => &["message", "headers", "auth", "definition", "settings"],
        }
    }

    /// The Scripts tab: a choice of pre-request or post-response, and that script.
    fn script_editor(main: &mut Vec<Node>, phase: &str, prefix: &str, pre: &str, post: &str) {
        let post_picked = phase == "post";
        let options = vec!["Pre-request".to_owned(), "Post-response".to_owned()];
        main.push(Node::Choice { id: "script-phase".into(), options, selected: Some(if post_picked { "Post-response" } else { "Pre-request" }.into()) });
        let (id, text) = if post_picked { ("post-script", post) } else { ("pre-script", pre) };
        main.push(live(&format!("{prefix}{id}"), vec![Field { multiline: true, wrap: true, code: true, fill: prefix.is_empty(), ..field("script", "", text) }]));
    }

    /// The address, metadata and settings of a gRPC call of `r`, its variables and auth filled in.
    fn grpc_call(c: &Collection, r: &Request, method: &str, messages: Vec<Vec<u8>>, body: bool) -> Result<rpc::Answer, String> {
        let r = if body { r.clone() } else { Request { body: String::new(), ..r.clone() } };
        let w = r.wire(c).inspect_err(|e| host::error(e))?;
        let metadata = w.headers.into_iter().filter(|(n, _)| !n.eq_ignore_ascii_case("content-type")).map(|(n, v)| http::Header { name: n.to_ascii_lowercase(), value: v }).collect();
        rpc::call(&rpc::Request { url: grpc::address(&w.url), method: method.into(), metadata, messages, timeout_ms: r.settings.timeout_ms, verify_tls: r.settings.verify_tls })
    }

    /// A schema asked of `r`'s server by reflection: its services, then the files that define them.
    fn reflect(c: &Collection, r: &Request) -> Result<prost_reflect::DescriptorPool, String> {
        // Reflection is quick: no waiting for ever on a server that does not answer.
        let r = Request { settings: model::Settings { timeout_ms: if r.settings.timeout_ms == 0 { 15_000 } else { r.settings.timeout_ms }, ..r.settings.clone() }, ..r.clone() };
        let ask = |messages: Vec<Vec<u8>>| {
            for path in grpc::REFLECTION {
                let a = grpc_call(c, &r, path, messages.clone(), false)?;
                match a.status {
                    0 => return Ok(a.messages),
                    12 => continue,
                    code => return Err(format!("Reflection failed: {code} {}{}", grpc::code(code), if a.message.is_empty() { String::new() } else { format!(", {}", a.message) })),
                }
            }
            Err("The server has no reflection. Import its .proto file in the Definition tab instead.".to_owned())
        };
        let (services, _) = grpc::told(&ask(vec![grpc::ask_services()])?)?;
        let services: Vec<String> = services.into_iter().filter(|s| !s.starts_with("grpc.reflection.")).collect();
        if services.is_empty() {
            return Err("The server lists no services.".into());
        }
        let (_, files) = grpc::told(&ask(grpc::ask_files(&services))?)?;
        grpc::pool(files)
    }

    /// `r` called by gRPC, its message from JSON, and the answer shown as JSON.
    fn grpc_send(c: &Collection, r: &Request, pool: &prost_reflect::DescriptorPool) -> Result<Answer, String> {
        let m = grpc::method(pool, &r.rpc)?;
        let w = r.wire(c)?;
        let messages = grpc::encode(&m, &w.body)?;
        let url = grpc::address(&w.url);
        let line = format!("gRPC {url}/{}", r.rpc);
        let a = grpc_call(c, r, &format!("/{}", r.rpc), messages, true).inspect_err(|e| host::error(&format!("{line} \u{b7} {e}")))?;
        let nanos = rpc::took_nanos();
        let said = format!("{line} \u{b7} {} {} \u{b7} {}", a.status, grpc::code(a.status), model::took_ns(nanos));
        if a.status == 0 { host::log(&said) } else { host::error(&said) }
        let decoded = grpc::decode(&m, &a.messages);
        let body = match (&decoded, a.messages.is_empty()) {
            (_, true) if !a.message.is_empty() => a.message.clone(),
            (Ok(json), false) => json.clone(),
            (Err(e), false) => e.clone(),
            _ => String::new(),
        };
        let headers = a.headers.into_iter().chain(a.trailers).map(|h| (h.name, h.value)).collect();
        Ok(Answer { url: format!("{url}/{}", r.rpc), status: 200, millis: a.millis, nanos, headers, body, grpc: Some(a.status), ..Answer::default() })
    }

    /// A request ready to go, with what its answer is read and logged with.
    struct Prepared {
        url: String,
        line: String,
        sent: String,
        wire: http::Request,
        settings: http::Settings,
        version: http::Version,
        payload: Option<http::Payload>,
        auth: Auth,
    }

    /// The answer to `r`, sent as it is with `c`'s variables. The console
    /// gets a line for it, as Postman's does: the request as it went out and
    /// what came back, red when it failed or the status is 400 or more.
    fn fetch(c: &Collection, r: &Request, jar: &[cookies::Cookie]) -> Result<Answer, String> {
        let p = prepare(c, r, jar)?;
        let got = http::send_over(&p.wire, &p.settings, p.payload.as_ref(), p.version);
        finish(&p, got)
    }

    fn prepare(c: &Collection, r: &Request, jar: &[cookies::Cookie]) -> Result<Prepared, String> {
        let method = if r.kind == Kind::Graphql { "POST".to_owned() } else { r.method.clone() };
        let model::Wire { url, mut headers, body, payload } = r.wire(c).inspect_err(|e| host::error(e))?;
        if url.trim().is_empty() {
            return Err("Enter a URL first.".into());
        }
        // The jar's cookies for the site, unless the request names its own.
        if let Some(cookie) = cookies::header(jar, &url, now()).filter(|_| !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("cookie"))) {
            headers.push(("Cookie".into(), cookie));
        }
        let shown = |hs: &[(String, String)]| hs.iter().map(|(n, v)| format!("\n  {n}: {v}")).collect::<String>();
        // Files by their names only: a path names the user.
        let shown_body = match &payload {
            Some(model::Payload::Parts(parts)) => parts.iter().map(|(n, v, file)| if *file { format!("{n}: {}", model::file_name(v)) } else { format!("{n}: {v}") }).collect::<Vec<_>>().join("\n"),
            Some(model::Payload::File(path)) => model::file_name(path).to_owned(),
            None => body.clone(),
        };
        let sent = format!("Request headers{}\n\nRequest body\n{shown_body}", shown(&headers));
        let line = format!("{method} {url}");
        let auth = r.auth_in(c);
        aws(&auth, &method, &url, &mut headers, payload.is_none().then_some(body.as_str()));
        let wire = http::Request { method, url: url.clone(), headers: headers.into_iter().map(|(name, value)| http::Header { name, value }).collect(), body };
        let settings = settings_of(&r.settings);
        let version = match r.settings.version() {
            "Auto" => http::Version::Auto,
            "HTTP/2" => http::Version::Http2,
            "HTTP/3" => http::Version::Http3Fallback,
            "HTTP/3 only" => http::Version::Http3,
            _ => http::Version::Http1,
        };
        let payload = payload.map(|p| match p {
            model::Payload::Parts(parts) => http::Payload::Parts(parts.into_iter().map(|(name, value, file)| http::Part { name, value, file }).collect()),
            model::Payload::File(path) => http::Payload::File(path),
        });
        Ok(Prepared { url, line, sent, wire, settings, version, payload, auth })
    }

    /// The answer `got` read for the request `p`, and logged.
    fn finish(p: &Prepared, mut got: Result<http::ResponseBytes, String>) -> Result<Answer, String> {
        let Prepared { url, line, sent, settings, version, payload, auth, .. } = p;
        let shown = |hs: &[(String, String)]| hs.iter().map(|(n, v)| format!("\n  {n}: {v}")).collect::<String>();
        let mut wire = p.wire.clone();
        // Digest answers the server's challenge, so it takes a 401 first.
        if let (Auth::Digest { username, password }, Ok(a)) = (&auth, &got) {
            let challenge = a.headers.iter().find(|h| a.status == 401 && h.name.eq_ignore_ascii_case("www-authenticate")).map(|h| h.value.clone());
            let path = url.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
            let mut nonce = [0u8; 8];
            let _ = getrandom::getrandom(&mut nonce);
            if let Some(header) = challenge.and_then(|ch| auth::digest(&ch, &wire.method, path, username, password, &auth::hex(&nonce))) {
                wire.headers.push(http::Header { name: "Authorization".into(), value: header });
                got = http::send_over(&wire, settings, payload.as_ref(), *version);
            }
        }
        // The answer just given: its time to the nanosecond.
        let nanos = http::took_nanos();
        let came = match http::answer_version() {
            http::Version::Http2 => "HTTP/2",
            http::Version::Http3 => "HTTP/3",
            _ => "HTTP/1.1",
        };
        let answer = got.map(|a| {
            // Text as text; other bytes kept as they are, with a readable stand-in for scripts.
            let (body, raw) = match String::from_utf8(a.body) {
                Ok(text) => (text, Vec::new()),
                Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), e.into_bytes()),
            };
            Answer { url: url.clone(), status: a.status, millis: a.millis, nanos, headers: a.headers.into_iter().map(|h| (h.name, h.value)).collect(), body, raw, version: came.into(), ..Answer::default() }
        });
        match &answer {
            Ok(a) => {
                let body = if a.raw.is_empty() { a.body.clone() } else { format!("{}, not text", model::size(a.raw.len())) };
                let text = format!("{line} \u{b7} {} {} \u{b7} {}\n{sent}\n\nResponse headers{}\n\nResponse body\n{body}", a.status, model::reason(a.status), a.took(), shown(&a.headers));
                if a.status >= 400 { host::error(&text) } else { host::log(&text) }
            }
            // The user's own Cancel is not a fault.
            Err(e) if e == "Cancelled." => host::log(&format!("{line} \u{b7} {e}")),
            Err(e) => host::error(&format!("{line} \u{b7} {e}\n{sent}")),
        }
        answer
    }

    /// Signs the headers when `auth` is AWS's. A body Portix builds (`None`)
    /// is not known here: its hash is left unsigned.
    fn aws(auth: &Auth, method: &str, url: &str, headers: &mut Vec<(String, String)>, body: Option<&str>) {
        if let Auth::Aws { access_key, secret_key, region, service, session_token } = auth {
            let key = auth::AwsKey { access: access_key, secret: secret_key, region, service, token: session_token };
            auth::aws_sign(method, url, headers, body, &key, &auth::amz_date(now()));
        }
    }

    /// The answer's Content-Type, without its parameters, in lower case.
    fn content_type(a: &Answer) -> String {
        a.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()).unwrap_or_default()
    }

    /// A page with a `<base>` to its own address, so its relative links and styles load from there.
    fn with_base(html: &str, url: &str) -> String {
        if html.to_ascii_lowercase().contains("<base") {
            return html.to_owned();
        }
        let tag = format!("<base href=\"{}\">", url.replace('"', "%22"));
        match html.to_ascii_lowercase().find("<head") .and_then(|at| html[at..].find('>').map(|end| at + end + 1)) {
            Some(at) => format!("{}{tag}{}", &html[..at], &html[at..]),
            None => format!("{tag}{html}"),
        }
    }

    fn settings_of(s: &model::Settings) -> http::Settings {
        // Empty waits with no limit, as Postman's 0 does.
        let timeout_ms = if s.timeout_ms == 0 { u32::MAX } else { s.timeout_ms };
        http::Settings { timeout_ms, follow_redirects: s.follow_redirects, verify_tls: s.verify_tls, proxy: s.proxy.trim().to_owned() }
    }

    /// A new access token for `o`, by its refresh token when it has one, else
    /// by its grant. The console says it was asked for, never what came.
    fn get_token(o: &mut OAuth2) -> Result<(), String> {
        if o.token_url.trim().is_empty() {
            return Err("Add the token URL in the Auth tab.".into());
        }
        let line = format!("POST {} (access token)", o.token_url);
        let can_refresh = !o.refresh_token.is_empty();
        for refresh in [true, false].into_iter().filter(|r| !r || can_refresh) {
            let (headers, body) = auth::token_request(o, refresh);
            let ask = http::Request { method: "POST".into(), url: o.token_url.clone(), headers: headers.into_iter().map(|(name, value)| http::Header { name, value }).collect(), body };
            let a = http::send_with(&ask, &settings_of(&model::Settings::default()), None).inspect_err(|e| host::error(&format!("{line} \u{b7} {e}")))?;
            match auth::token_answer(o, a.status, &a.body, now()) {
                Ok(()) => {
                    host::log(&format!("{line} \u{b7} {} {}", a.status, model::reason(a.status)));
                    return Ok(());
                }
                Err(e) => {
                    host::error(&format!("{line} \u{b7} {} {} \u{b7} {e}", a.status, model::reason(a.status)));
                    if !refresh {
                        return Err(e);
                    }
                }
            }
        }
        unreachable!("the grant is always tried")
    }

    /// `pm.sendRequest`: through Portix, with a line in the console as a Send gets.
    fn script_send(s: &script::Sent) -> Result<script::Got, String> {
        let headers = s.headers.iter().filter(|h| h.on && !h.key.is_empty()).map(|h| http::Header { name: h.key.clone(), value: h.value.clone() }).collect();
        let line = format!("{} {} (pm.sendRequest)", s.method, s.url);
        match http::send(&http::Request { method: s.method.clone(), url: s.url.clone(), headers, body: s.body.clone() }) {
            Ok(a) => {
                let text = format!("{line} \u{b7} {} {} \u{b7} {}\n\nResponse body\n{}", a.status, model::reason(a.status), model::took_ns(http::took_nanos()), a.body);
                if a.status >= 400 { host::error(&text) } else { host::log(&text) }
                Ok(script::Got { code: a.status, millis: a.millis, headers: a.headers.into_iter().map(|h| (h.name, h.value)).collect(), body: a.body })
            }
            Err(e) => {
                host::error(&format!("{line} \u{b7} {e}"));
                Err(e)
            }
        }
    }

    /// Sends `r` between its scripts: the collection's, its folders', then
    /// the request's pre-request ones, the request, then the post-response ones. The
    /// variables come back when the scripts changed them.
    fn scripted_send(c: &Collection, r: &Request, environment: &str, jar: &[cookies::Cookie]) -> (Result<Answer, String>, Option<Vec<Kv>>) {
        let ctx = script::Ctx::new(&r.name, environment, script_send);
        let (c2, r2, pre) = match script::prepare(c, r, &ctx) {
            Ok(x) => x,
            Err((e, logged)) => {
                logged.iter().for_each(|l| host::log(l));
                host::error(&e);
                return (Err(e), None);
            }
        };
        pre.console.iter().for_each(|l| host::log(l));
        let mut answer = fetch(&c2, &r2, jar);
        let mut variables = c2.variables;
        if let Ok(a) = &mut answer {
            let got = script::Got { code: a.status, millis: a.millis, headers: a.headers.clone(), body: a.body.clone() };
            let post = script::run(&c.scripts(r, true), variables, pre.request, Some(got), &ctx);
            variables = post.variables;
            a.tests = post.tests;
            post.console.iter().for_each(|l| host::log(l));
            if let Some(e) = post.error {
                host::error(&format!("Post-response script failed: {e}"));
            }
        }
        let changed = variables != c.variables;
        (answer, changed.then_some(variables))
    }

    /// Puts a leaf under the folder path `folder` in `items`, making folders on the way.
    fn place(items: &mut Vec<TreeItem>, ci: usize, folder: &[String], depth: usize, leaf: TreeItem, menu: &[String]) {
        let Some(name) = folder.get(depth) else {
            items.push(leaf);
            return;
        };
        let id = format!("{ci}/f/{}", folder[..=depth].join("/"));
        let at = match items.iter().position(|i| i.id == id) {
            Some(at) => at,
            None => {
                items.push(TreeItem { id, label: name.clone(), open: true, opens: true, folds: true, menu: menu.to_vec(), drag: true, ..Default::default() });
                items.len() - 1
            }
        };
        place(&mut items[at].children, ci, folder, depth + 1, leaf, menu);
    }

    /// `name`, or with " copy" added until no folder inside `at` of `c` has it.
    fn free_name(c: &Collection, at: &[String], mut name: String) -> String {
        while c.requests.iter().any(|r| r.folder.len() > at.len() && r.folder.starts_with(at) && r.folder[at.len()] == name) {
            name += " copy";
        }
        name
    }

    /// Folders before requests at every level, each by name, with numbers in order ("Request 2" before "Request 10").
    /// An icon before each action of the tree's ⋯ menus.
    fn iconed(items: &mut [TreeItem]) {
        for i in items {
            i.menu_icons = i
                .menu
                .iter()
                .map(|a| {
                    match a.as_str() {
                        "Add request" => "add",
                        "Run" => "play_arrow",
                        "Share" => "share",
                        "Duplicate" => "library_add",
                        "Copy" => "copy",
                        "Paste" => "content_paste",
                        "Rename" => "edit",
                        "Move to folder…" => "drive_file_move",
                        "Reload" => "refresh",
                        "Delete" | "Clear history" => "delete",
                        _ => "",
                    }
                    .to_owned()
                })
                .collect();
            iconed(&mut i.children);
        }
    }

    fn sort(items: &mut [TreeItem]) {
        items.sort_by_cached_key(|i| (!i.id.contains("/f/"), model::natural(&i.label)));
        for i in items {
            sort(&mut i.children);
        }
    }

    /// The requests in folder `path` of `c`, with their folders made relative to it.
    fn inside(c: &Collection, path: &[String]) -> Vec<Request> {
        c.requests.iter().filter(|r| r.folder.starts_with(path)).map(|r| Request { folder: r.folder[path.len()..].to_vec(), ..r.clone() }).collect()
    }

    /// The scripts of folder `path` of `c` and the folders inside it, their paths made relative to it.
    fn folders_in(c: &Collection, path: &[String]) -> Vec<Folder> {
        c.folders.iter().filter(|f| f.path.starts_with(path)).map(|f| Folder { path: f.path[path.len()..].to_vec(), ..f.clone() }).collect()
    }

    /// What Copy keeps for Paste.
    #[derive(Clone)]
    enum Clip {
        Request(Box<Request>),
        /// A collection or folder: its name, its requests and its folders' scripts, with the folders inside it.
        Folder(String, Vec<Request>, Vec<Folder>),
    }

    /// What a line in the tree stands for.
    enum Item {
        Collection(usize),
        Folder(usize, Vec<String>),
        Example(usize, usize, usize),
        Request(usize, usize),
    }

    impl State {
        fn load(&mut self) {
            self.loaded = true;
            self.below = storage::get(PLACE).as_deref() == Some("below");
            self.hide_side = storage::get(SIDEBAR).as_deref() == Some("hidden");
            self.shut = serde_json::from_str(&storage::get(FOLDS).unwrap_or_default()).unwrap_or_default();
            self.code_lang = storage::get(LANG).filter(|l| snippet::LANGS.contains(&l.as_str())).unwrap_or_else(|| snippet::DEFAULT.into());
            self.environments = files::read(ENVS).ok().flatten().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            self.environment = storage::get(ENV).unwrap_or_default();
            self.trusted = serde_json::from_str(&storage::get(TRUSTED).unwrap_or_default()).unwrap_or_default();
            let json = |name| files::read(name).ok().flatten().unwrap_or_default();
            self.history = serde_json::from_str(&json(HISTORY)).unwrap_or_default();
            self.jar = serde_json::from_str(&json(JAR)).unwrap_or_default();
            self.home = folders::home().unwrap_or_default();
            let names: Vec<String> = serde_json::from_str(&storage::get(KEY).unwrap_or_default()).unwrap_or_default();
            let (mut moved, mut failed) = (false, Vec::new());
            for n in names {
                if is_folder(&n) {
                    match self.read_collection(&n) {
                        Ok(c) => self.collections.push((n, c)),
                        Err(e) => {
                            failed.push(format!("{}: {e}", folder_name(&n)));
                            self.missing.push(n);
                        }
                    }
                    continue;
                }
                // A collection from before folders: into a folder of its own, and its file gone once all is written.
                let Some(mut c) = files::read(&n).ok().flatten().and_then(|t| serde_json::from_str::<Collection>(&t).ok()) else { continue };
                fill_secrets(&format!("c/{n}"), &mut c.variables);
                let dir = self.free_dir(&self.home, &c.name);
                match write_tree(&dir, &[], &disk::split(&c.stored())) {
                    Ok(()) => {
                        let _ = files::remove(&n);
                        self.disk.insert(dir.clone(), disk::split(&c.stored()));
                        self.collections.push((dir, c));
                        moved = true;
                    }
                    Err(e) => failed.push(format!("{}: {e}", c.name)),
                }
            }
            for e in &mut self.environments {
                fill_secrets(&format!("e/{}", e.name), &mut e.variables);
            }
            // Changes not saved last time, onto the request they were made to if it is still there.
            let kept: Vec<(String, usize, String, Request)> = serde_json::from_str(&json(UNSAVED)).unwrap_or_default();
            for (dir, ri, name, w) in kept {
                let ci = self.collections.iter().position(|(d, c)| *d == dir && c.requests.get(ri).is_some_and(|r| r.name == name));
                if let Some(ci) = ci {
                    self.work.push((Open::Request(ci, ri), w));
                }
            }
            self.kept = self.secret_vars();
            if moved {
                // Their secrets move to the folder's keys, and the list names the folders.
                self.kept.clear();
                self.sync_secrets();
                let _ = self.save_list();
            }
            if !failed.is_empty() {
                self.notice = Some((format!("Could not open {}", failed.join("; ")), true));
            }
        }

        /// Every secret variable by its keychain key, `c/<folder's tag>/<name>`
        /// or `e/<environment>/<name>`, with its value.
        fn secret_vars(&self) -> Vec<(String, String)> {
            let of = |scope: String, vars: &[Kv]| vars.iter().filter(|v| v.secret && !v.key.is_empty()).map(|v| (format!("{scope}/{}", v.key), v.value.clone())).collect::<Vec<_>>();
            let collections = self.collections.iter().flat_map(|(n, c)| of(scope(n), &c.variables));
            collections.chain(self.environments.iter().flat_map(|e| of(format!("e/{}", e.name), &e.variables))).collect()
        }

        /// Puts the secret values that changed in the keychain, and takes out
        /// the ones no variable holds any more.
        fn sync_secrets(&mut self) {
            let now = self.secret_vars();
            let mut failed = None;
            for (k, v) in now.iter().filter(|kv| !self.kept.contains(kv)) {
                if let Err(e) = secrets::set(k, v) {
                    failed = Some(e);
                }
            }
            let away: Vec<String> = self.missing.iter().map(|d| format!("{}/", scope(d))).collect();
            for k in secrets::keys().into_iter().filter(|k| !now.iter().any(|(n, _)| n == k) && !away.iter().any(|a| k.starts_with(a))) {
                let _ = secrets::remove(&k);
            }
            self.kept = now;
            if let Some(e) = failed {
                self.notice = Some((format!("Could not keep a secret in the keychain: {e}"), true));
            }
        }

        /// Writes what changed of collection `ci` in its folder, and the list; a failure is said.
        fn save(&mut self, ci: usize) {
            let Some((dir, c)) = self.collections.get(ci) else { return };
            let files = disk::split(&c.stored());
            let wrote = write_tree(dir, self.disk.get(dir).map_or(&[][..], |f| &f[..]), &files);
            if wrote.is_ok() {
                self.disk.insert(dir.clone(), files);
            }
            if let Err(e) = wrote.and_then(|_| self.save_list()) {
                self.notice = Some((format!("Could not save: {e}"), true));
            }
            self.sync_secrets();
        }

        /// Writes the environments and which is in use; a failure is said.
        fn save_envs(&mut self) {
            let stored: Vec<Environment> = self.environments.iter().map(|e| Environment { name: e.name.clone(), variables: model::bare(&e.variables) }).collect();
            let wrote = files::write(ENVS, &serde_json::to_string(&stored).unwrap_or_default()).and_then(|_| storage::set(ENV, &self.environment));
            if let Err(e) = wrote {
                self.notice = Some((format!("Could not save: {e}"), true));
            }
            self.sync_secrets();
        }

        /// Writes the history and the cookie jar; a failure is said.
        fn save_kept(&mut self) {
            let write = |name: &str, text: String| files::write(name, &text);
            let wrote = write(HISTORY, serde_json::to_string(&self.history).unwrap_or_default()).and_then(|_| write(JAR, serde_json::to_string(&self.jar).unwrap_or_default()));
            if let Err(e) = wrote {
                self.notice = Some((format!("Could not save: {e}"), true));
            }
        }

        fn env(&self) -> Option<&Environment> {
            self.environments.iter().find(|e| e.name == self.environment)
        }

        fn save_list(&self) -> Result<(), String> {
            let names: Vec<&String> = self.collections.iter().map(|(n, _)| n).chain(&self.missing).collect();
            storage::set(KEY, &serde_json::to_string(&names).unwrap_or_default())
        }

        /// The collection in folder `dir`, with its secrets; remembers its files.
        fn read_collection(&mut self, dir: &str) -> Result<Collection, String> {
            let (files, unread) = read_tree(dir)?;
            let (mut c, skipped) = disk::join(&files)?;
            fill_secrets(&scope(dir), &mut c.variables);
            self.disk.insert(dir.to_owned(), files.into_iter().filter(|(p, _)| !skipped.contains(p)).collect());
            let bad = unread + skipped.len();
            if bad > 0 {
                self.notice = Some((format!("{bad} file{} in {} could not be read and {} left out.", if bad == 1 { "" } else { "s" }, folder_name(dir), if bad == 1 { "is" } else { "are" }), true));
            }
            Ok(c)
        }

        /// A folder in `parent` for a collection named `name`, not in use.
        fn free_dir(&self, parent: &str, name: &str) -> String {
            let there: Vec<String> = folders::entries(parent).ok().flatten().unwrap_or_default().into_iter().map(|e| e.name.to_lowercase()).collect();
            let n = disk::free(&disk::file_name(name), |n| there.contains(&n.to_lowercase()) || self.collections.iter().any(|(d, _)| d.to_lowercase() == format!("{parent}/{n}").to_lowercase()));
            format!("{parent}/{n}")
        }

        /// Whether collection `ci` lives in the extension's own folder, not one of the user's.
        fn in_home(&self, ci: usize) -> bool {
            !self.home.is_empty() && self.collections.get(ci).is_some_and(|(d, _)| d.starts_with(&format!("{}/", self.home)))
        }

        /// How many of the scripts `r` runs in collection `ci` came into its folder from
        /// outside Portix and are not trusted yet: a git pull or another app may have put
        /// them there. None in Portix's own folders, whose imports are asked about.
        fn untrusted(&self, ci: usize, r: &Request) -> usize {
            let Some((dir, c)) = self.collections.get(ci).filter(|_| !self.in_home(ci)) else { return 0 };
            let known = self.trusted.get(dir).map_or(&[][..], |t| &t[..]);
            c.scripts(r, false).into_iter().chain(c.scripts(r, true)).filter(|s| !s.trim().is_empty() && !known.contains(&auth::sha256(s.as_bytes()))).count()
        }

        /// Trusts the scripts of collection `ci` now there, its unsaved changes' included, and
        /// `typed` besides; the ones that are gone are forgotten. With `all` false only the
        /// ones trusted before stay trusted, so typing in one script trusts no other.
        fn trust(&mut self, ci: usize, typed: Option<&str>, all: bool) {
            let Some((dir, c)) = self.collections.get(ci).filter(|_| !self.in_home(ci)) else { return };
            let work = self.work.iter().filter(|(o, _)| matches!(o, Open::Request(x, _) if *x == ci)).flat_map(|(_, w)| [w.pre_script.as_str(), w.post_script.as_str()]);
            let before = self.trusted.get(dir).cloned().unwrap_or_default();
            let mut now: Vec<String> = c.all_scripts().into_iter().chain(work).map(|s| auth::sha256(s.as_bytes())).filter(|h| all || before.contains(h)).collect();
            now.extend(typed.filter(|s| !s.trim().is_empty()).map(|s| auth::sha256(s.as_bytes())));
            now.sort();
            now.dedup();
            self.trusted.insert(dir.clone(), now);
            if let Err(e) = storage::set(TRUSTED, &serde_json::to_string(&self.trusted).unwrap_or_default()) {
                self.notice = Some((format!("Could not save: {e}"), true));
            }
        }

        /// A new collection, in a folder of its own.
        fn add(&mut self, c: Collection) -> usize {
            let dir = self.free_dir(&self.home, &c.name);
            self.collections.push((dir, c));
            let ci = self.collections.len() - 1;
            self.save(ci);
            ci
        }

        fn current(&self) -> Option<Open> {
            self.active.and_then(|i| self.tabs.get(i)).map(|(o, _)| *o)
        }

        fn request(&self, open: Open) -> Option<(&Collection, &Request)> {
            if let (Open::Request(ci, _), Some((_, w))) = (open, self.work.iter().find(|(o, _)| *o == open)) {
                return Some((&self.collections.get(ci)?.1, w));
            }
            let (c, ri) = match open {
                Open::Request(ci, ri) => (&self.collections.get(ci)?.1, ri),
                Open::Draft(i) => (&self.drafts, i),
                Open::Settings(_) | Open::Folder(..) | Open::Example(..) | Open::Environment(_) | Open::Runner => return None,
            };
            Some((c, c.requests.get(ri)?))
        }

        /// Opens `open` in a tab, or goes to the tab already showing it.
        fn open(&mut self, open: Open) {
            self.closed.retain(|(o, _)| *o != open);
            let i = match self.tabs.iter().position(|(o, _)| *o == open) {
                Some(i) => i,
                None => {
                    self.tabs.push((open, None));
                    self.tabs.len() - 1
                }
            };
            self.active = Some(i);
            self.renaming = None;
            if let Some((_, r)) = self.request(open) {
                let tabs = request_tabs(r.kind);
                if !tabs.contains(&self.tab) {
                    self.tab = tabs[0];
                }
            }
        }

        /// Whether a tab shows the dot of unsaved changes, as Postman does:
        /// a draft changed since it was made, or a request with work unsaved.
        fn marked(&self, o: Open) -> bool {
            match (&o, self.request(o)) {
                (Open::Draft(_), Some((_, r))) => *r != Request::new(&r.name),
                (Open::Request(..), Some(_)) => self.unsaved(o),
                _ => false,
            }
        }

        /// What a tab shows as its title; empty when what it showed is gone.
        fn tab_label(&self, o: Open) -> String {
            match (&o, self.request(o)) {
                // The kind or method shows beside it, as `tab_of` adds them.
                (_, Some((_, r))) => r.name.clone(),
                (Open::Settings(ci), _) => self.collections.get(*ci).map_or(String::new(), |(_, c)| c.name.clone()),
                (Open::Example(ci, ri, ei), _) => self.example(*ci, *ri, *ei).map_or(String::new(), |(_, x)| x.name.clone()),
                (Open::Folder(ci, fi), _) => self.collections.get(*ci).and_then(|(_, c)| c.folders.get(*fi)).and_then(|f| f.path.last()).cloned().unwrap_or_default(),
                (Open::Environment(i), _) => self.environments.get(*i).map_or(String::new(), |e| e.name.clone()),
                (Open::Runner, _) => "Runner".into(),
                _ => String::new(),
            }
        }

        /// A tab for what is open: a request's kind as its icon, or its HTTP method as a tag coloured as the tree's.
        fn tab_of(&self, id: String, o: Open, label: String) -> Tab {
            let r = match o {
                Open::Example(ci, ri, ei) => self.example(ci, ri, ei).map(|(r, _)| r),
                _ => self.request(o).map(|(_, r)| r),
            };
            let mut t = Tab { id, label, ..Tab::default() };
            match r.map(|r| (r, kind_icon(r.kind))) {
                Some((_, Some((icon, c)))) => (t.icon, t.icon_color) = (icon.into(), Some(c)),
                Some((r, None)) => (t.tag, t.tag_color) = (tag(r).0.into(), Some(method_color(&r.method))),
                None => {}
            }
            t
        }

        fn close(&mut self, i: usize) {
            if i >= self.tabs.len() {
                return;
            }
            let label = self.tab_label(self.tabs[i].0);
            // A new request never touched is not worth reopening.
            let blank = matches!(self.tabs[i].0, Open::Draft(_)) && !self.unsaved(self.tabs[i].0);
            let (gone, _) = self.tabs.remove(i);
            if let Some(at) = self.sending.iter().position(|(o, ..)| *o == gone) {
                http::cancel(self.sending.remove(at).1);
            }
            if self.work.iter().any(|(o, _)| *o == gone) {
                self.work.retain(|(o, _)| *o != gone);
                self.keep_work();
            }
            self.closed.retain(|(o, _)| *o != gone);
            if !blank {
                model::remember(&mut self.closed, (gone, label));
            }
            self.live.retain(|(o, _)| *o != gone);
            self.active = match self.active {
                _ if self.tabs.is_empty() => None,
                Some(a) if a > i || a == self.tabs.len() => Some(a - 1),
                a => a,
            };
            if let Some(open) = self.current() {
                self.open(open);
            }
        }

        /// Whether `open` is a draft changed since it was made, so closing it loses something.
        fn unsaved(&self, open: Open) -> bool {
            self.work.iter().any(|(o, _)| *o == open) || matches!(open, Open::Draft(_)) && self.request(open).is_some_and(|(_, r)| *r != Request::new(&r.name))
        }

        /// Closes the tab showing `open`, if one does.
        fn close_open(&mut self, open: Open) {
            if let Some(i) = self.tabs.iter().position(|(o, _)| *o == open) {
                self.close(i);
            }
        }

        /// Closes tabs `picked`; without `force`, those with changes not saved
        /// stay open, and Portix asks about each in turn, as Postman does.
        fn close_tabs(&mut self, picked: Vec<usize>, force: bool) {
            let opens: Vec<Open> = picked.into_iter().filter_map(|i| self.tabs.get(i).map(|(o, _)| *o)).collect();
            let (ask, now): (Vec<Open>, Vec<Open>) = opens.into_iter().partition(|o| !force && self.unsaved(*o));
            for o in now {
                self.close_open(o);
            }
            self.closing = ask;
            self.ask_next_close();
        }

        /// Shows the next tab asked about, so its request is in view behind the question.
        fn ask_next_close(&mut self) {
            self.closing.retain(|o| self.tabs.iter().any(|(t, _)| t == o));
            if let Some(&o) = self.closing.first() {
                self.open(o);
            }
        }

        /// Closes the tabs `gone` picks and moves the others with `shift`, after a delete.
        fn forget(&mut self, gone: impl Fn(Open) -> bool, shift: impl Fn(Open) -> Open) {
            let active = self.current();
            self.tabs.retain(|(o, _)| !gone(*o));
            for (o, _) in &mut self.tabs {
                *o = shift(*o);
            }
            self.live.retain(|(o, _)| !gone(*o));
            for (o, _) in &mut self.live {
                *o = shift(*o);
            }
            self.work.retain(|(o, _)| !gone(*o));
            for (o, _) in &mut self.work {
                *o = shift(*o);
            }
            self.sending.retain(|(o, id, ..)| !gone(*o) || {
                http::cancel(*id);
                false
            });
            for (o, ..) in &mut self.sending {
                *o = shift(*o);
            }
            self.closed.retain(|(o, _)| !gone(*o));
            for (o, _) in &mut self.closed {
                *o = shift(*o);
            }
            let kept = active.filter(|o| !gone(*o)).map(&shift);
            self.active = kept.and_then(|o| self.tabs.iter().position(|(t, _)| *t == o)).or((!self.tabs.is_empty()).then_some(0));
        }

        /// Changes the open request and keeps it.
        fn edit(&mut self, change: impl FnOnce(&mut Request)) {
            if let Some(Open::Draft(i)) = self.current() {
                if let Some(r) = self.drafts.requests.get_mut(i) {
                    change(r);
                }
                return;
            }
            let Some(open @ Open::Request(ci, ri)) = self.current() else { return };
            let Some(stored) = self.collections.get(ci).and_then(|(_, c)| c.requests.get(ri)) else { return };
            let at = self.work.iter().position(|(o, _)| *o == open);
            let mut r = at.map_or_else(|| stored.clone(), |i| self.work[i].1.clone());
            change(&mut r);
            let same = r == *stored;
            match at {
                Some(i) if same => drop(self.work.remove(i)),
                Some(i) => self.work[i].1 = r,
                None if !same => self.work.push((open, r)),
                None => {}
            }
            self.keep_work();
        }

        /// Writes the changes of saved request `open` to its collection.
        fn commit(&mut self, open: Open) {
            let Some(i) = self.work.iter().position(|(o, _)| *o == open) else { return };
            let Open::Request(ci, ri) = open else { return };
            let (_, w) = self.work.remove(i);
            if let Some(r) = self.collections.get_mut(ci).and_then(|(_, c)| c.requests.get_mut(ri)) {
                // Its name, folder and examples are the tree's: kept as they are now.
                *r = Request { name: std::mem::take(&mut r.name), folder: std::mem::take(&mut r.folder), examples: std::mem::take(&mut r.examples), ..w };
                self.save(ci);
            }
            self.keep_work();
        }

        /// Writes the changes not saved yet, each with where its request is, for the next start.
        fn keep_work(&mut self) {
            let kept: Vec<(&str, usize, &str, &Request)> = self
                .work
                .iter()
                .filter_map(|(o, w)| match *o {
                    Open::Request(ci, ri) => self.collections.get(ci).and_then(|(dir, c)| c.requests.get(ri).map(|r| (dir.as_str(), ri, r.name.as_str(), w))),
                    _ => None,
                })
                .collect();
            if let Err(e) = files::write(UNSAVED, &serde_json::to_string(&kept).unwrap_or_default()) {
                self.notice = Some((format!("Could not keep the changes not saved: {e}"), true));
            }
        }

        /// The collection of the open tab.
        fn collection_index(&self) -> Option<usize> {
            match self.current()? {
                Open::Request(ci, _) | Open::Settings(ci) | Open::Folder(ci, _) | Open::Example(ci, ..) => Some(ci),
                Open::Draft(_) | Open::Environment(_) | Open::Runner => None,
            }
        }

        fn edit_collection(&mut self, change: impl FnOnce(&mut Collection)) {
            let Some(ci) = self.collection_index() else { return };
            change(&mut self.collections[ci].1);
            self.save(ci);
        }

        fn new_request(&mut self, kind: Kind) {
            let ci = match self.collection_index() {
                Some(ci) => ci,
                None if !self.collections.is_empty() => 0,
                None => self.add(Collection { name: "My requests".into(), auth: Auth::None, ..Default::default() }),
            };
            self.new_request_in(kind, ci, Vec::new());
        }

        /// A new request in collection `ci`, inside `folder`, opened in a tab.
        fn new_request_in(&mut self, kind: Kind, ci: usize, folder: Vec<String>) {
            let c = &mut self.collections[ci].1;
            let name = format!("Request {}", c.requests.len() + 1);
            let mut r = match kind {
                Kind::Graphql => Request::new_graphql(&name),
                Kind::Grpc => Request { kind, body_mode: BodyMode::Json, body: "{}".into(), ..Request::new(&name) },
                _ => Request { kind, ..Request::new(&name) },
            };
            r.folder = folder;
            c.requests.push(r);
            let ri = c.requests.len() - 1;
            self.save(ci);
            self.tab = request_tabs(kind)[0];
            self.open(Open::Request(ci, ri));
        }

        /// `requests` in a new folder `name` inside folder `at` of collection `ci`; a name already there gets " copy" added.
        fn paste(&mut self, ci: usize, at: Vec<String>, name: String, requests: Vec<Request>, folders: Vec<Folder>) {
            let c = &mut self.collections[ci].1;
            let name = free_name(c, &at, name);
            let under = |p: Vec<String>| at.iter().cloned().chain([name.clone()]).chain(p).collect();
            for mut r in requests {
                r.folder = under(r.folder);
                c.requests.push(r);
            }
            c.folders.extend(folders.into_iter().map(|f| Folder { path: under(f.path), ..f }));
            self.save(ci);
        }

        /// A request or folder dragged onto `to`: into that collection or folder, or beside that request.
        fn move_item(&mut self, item: &str, to: &str) {
            let (tci, at) = match self.item(to) {
                Some(Item::Collection(ci)) => (ci, Vec::new()),
                Some(Item::Folder(ci, path)) => (ci, path),
                Some(Item::Request(ci, ri)) => (ci, self.collections[ci].1.requests[ri].folder.clone()),
                Some(Item::Example(..)) | None => return,
            };
            match self.item(item) {
                Some(Item::Request(ci, ri)) if ci == tci => {
                    self.collections[ci].1.requests[ri].folder = at;
                    self.save(ci);
                }
                Some(Item::Request(ci, ri)) => {
                    let mut r = self.collections[ci].1.requests[ri].clone();
                    // Changes not saved go with it; deleting it would drop them.
                    let edits = self.work.iter().position(|(o, _)| *o == Open::Request(ci, ri)).map(|i| self.work.remove(i).1);
                    self.delete_request(ci, ri);
                    r.folder = at.clone();
                    self.collections[tci].1.requests.push(r);
                    if let Some(mut w) = edits {
                        w.folder = at;
                        self.work.push((Open::Request(tci, self.collections[tci].1.requests.len() - 1), w));
                        self.keep_work();
                    }
                    self.save(tci);
                }
                // Not into itself, and not where it already is.
                Some(Item::Folder(ci, path)) if ci == tci && (at.starts_with(&path) || at == path[..path.len() - 1]) => return,
                // In the same collection only the paths change, so open tabs stay.
                Some(Item::Folder(ci, path)) if ci == tci => {
                    let c = &mut self.collections[ci].1;
                    let name = free_name(c, &at, path[path.len() - 1].clone());
                    let moved = |p: &[String]| at.iter().cloned().chain([name.clone()]).chain(p[path.len()..].iter().cloned()).collect();
                    for r in c.requests.iter_mut().filter(|r| r.folder.starts_with(&path)) {
                        r.folder = moved(&r.folder);
                    }
                    for f in c.folders.iter_mut().filter(|f| f.path.starts_with(&path)) {
                        f.path = moved(&f.path);
                    }
                    self.save(ci);
                }
                Some(Item::Folder(ci, path)) => {
                    let (requests, folders) = (inside(&self.collections[ci].1, &path), folders_in(&self.collections[ci].1, &path));
                    // Its folders' tabs go: the indices of the rest change.
                    self.collections[ci].1.folders.retain(|f| !f.path.starts_with(&path));
                    self.forget(|o| matches!(o, Open::Folder(c, _) if c == ci), |o| o);
                    let gone: Vec<usize> = (0..self.collections[ci].1.requests.len()).filter(|ri| self.collections[ci].1.requests[*ri].folder.starts_with(&path)).collect();
                    for ri in gone.into_iter().rev() {
                        self.delete_request(ci, ri);
                    }
                    self.paste(tci, at, path[path.len() - 1].clone(), requests, folders);
                }
                _ => return,
            }
            self.notice = None;
        }

        /// What a tree item's id names, if it still exists: `c<ci>`, `<ci>/<ri>` or `<ci>/f/<folder path>`.
        /// A tree branch's name that stays when the list's order changes: its collection's folder, and its folder path or request.
        fn fold_key(&self, id: &str) -> Option<String> {
            let dir = |ci: usize| &self.collections[ci].0;
            Some(match self.item(id)? {
                Item::Collection(ci) => format!("{}", dir(ci)),
                Item::Folder(ci, path) => format!("{}\u{1f}{}", dir(ci), path.join("/")),
                Item::Request(ci, ri) => {
                    let r = &self.collections[ci].1.requests[ri];
                    format!("{}\u{1f}{}\u{1f}{}", dir(ci), r.folder.join("/"), r.name)
                }
                Item::Example(..) => return None,
            })
        }

        /// Shuts the tree's branches the user closed.
        fn shut_folds(&self, items: &mut [TreeItem]) {
            for i in items {
                if !i.children.is_empty() {
                    if self.fold_key(&i.id).is_some_and(|k| self.shut.contains(&k)) {
                        i.open = false;
                    }
                    self.shut_folds(&mut i.children);
                }
            }
        }

        fn item(&self, id: &str) -> Option<Item> {
            let ci_ok = |ci: usize| ci < self.collections.len();
            if let Some(ci) = id.strip_prefix('c').and_then(|c| c.parse().ok()).filter(|ci| ci_ok(*ci)) {
                return Some(Item::Collection(ci));
            }
            let mut parts = id.splitn(3, '/');
            let ci = parts.next()?.parse().ok().filter(|ci| ci_ok(*ci))?;
            let request = |ri: &str| ri.parse().ok().filter(|ri| *ri < self.collections[ci].1.requests.len());
            match (parts.next()?, parts.next()) {
                ("f", Some(path)) => Some(Item::Folder(ci, path.split('/').map(str::to_owned).collect())),
                (ri, None) => request(ri).map(|ri| Item::Request(ci, ri)),
                (ri, Some(e)) => {
                    let ri = request(ri)?;
                    let ei = e.strip_prefix('e')?.parse().ok().filter(|ei| *ei < self.collections[ci].1.requests[ri].examples.len())?;
                    Some(Item::Example(ci, ri, ei))
                }
            }
        }

        fn import(&mut self, text: &str) {
            if let Some(mut e) = postman::environment(text) {
                // The one in use is picked by name, so names stay apart.
                while self.environments.iter().any(|x| x.name == e.name) {
                    e.name += " copy";
                }
                self.notice = Some((format!("Imported environment {} with {} variable{}.", e.name, e.variables.len(), if e.variables.len() == 1 { "" } else { "s" }), false));
                self.environments.push(e);
                self.folded[1] = false;
                self.save_envs();
                self.open(Open::Environment(self.environments.len() - 1));
                return;
            }
            match import::any(text) {
                Ok((c, left_out)) => {
                    let (name, count, scripts) = (c.name.clone(), c.requests.len(), c.script_count());
                    let choose = choose_again(&c.requests);
                    let ci = self.add(c);
                    self.vetting = (scripts > 0).then_some(ci);
                    self.open(if count > 0 { Open::Request(ci, 0) } else { Open::Settings(ci) });
                    let mut said = format!("Imported {count} request{} from {name}.", if count == 1 { "" } else { "s" });
                    if !left_out.is_empty() {
                        said += &format!(" Left out, as this extension has no place for them: {}.", left_out.join(", "));
                    }
                    self.notice = Some((said + &choose, false));
                }
                Err(e) => self.notice = Some((format!("Could not import: {e}"), true)),
            }
        }

        /// The OAuth 2.0 auth `open` goes with, and the collection to save it in.
        fn oauth(&mut self, open: Open) -> Option<(&mut OAuth2, Option<usize>)> {
            let (c, ci, ri) = match open {
                Open::Request(ci, ri) => (&mut self.collections.get_mut(ci)?.1, Some(ci), Some(ri)),
                Open::Settings(ci) => (&mut self.collections.get_mut(ci)?.1, Some(ci), None),
                Open::Draft(i) => (&mut self.drafts, None, Some(i)),
                _ => return None,
            };
            let own = ri.and_then(|ri| c.requests.get(ri)).is_some_and(|r| r.auth != Auth::Inherit);
            let auth = match ri {
                Some(ri) if own => &mut c.requests[ri].auth,
                _ => &mut c.auth,
            };
            match auth {
                Auth::OAuth2(o) => Some((o, ci)),
                _ => None,
            }
        }

        /// Gets `open` an access token when it has none that lasts, or always when `again`.
        fn token(&mut self, open: Open, again: bool) -> Result<(), String> {
            let vars: Vec<(String, String)> = match open {
                Open::Request(ci, _) | Open::Settings(ci) => self.collections.get(ci).map(|(_, c)| c.resolved(self.env()).variables).unwrap_or_default(),
                _ => self.drafts.resolved(self.env()).variables,
            }
            .into_iter()
            .filter(|v| v.on)
            .map(|v| (v.key, v.value))
            .collect();
            let Some((o, _)) = self.oauth(open) else { return Ok(()) };
            if !again && o.fresh(now()) {
                return Ok(());
            }
            let Auth::OAuth2(mut filled) = Auth::OAuth2(Box::new(o.clone())).filled(&|s| model::fill(s, &vars)) else { return Ok(()) };
            get_token(&mut filled)?;
            if let Some((o, ci)) = self.oauth(open) {
                (o.access_token, o.refresh_token, o.expires_at) = (filled.access_token, filled.refresh_token, filled.expires_at);
                if let Some(ci) = ci {
                    self.save(ci);
                }
            }
            Ok(())
        }

        /// Connects the open WebSocket or event stream, or disconnects it.
        fn connect(&mut self) {
            let Some(open) = self.current() else { return };
            if let Some((_, l)) = self.live.iter_mut().find(|(o, l)| *o == open && l.id.is_some()) {
                l.end("Disconnected.");
                return;
            }
            if let Err(e) = self.token(open, false) {
                self.notice = Some((e, true));
                return;
            }
            let Some((c, r)) = self.request(open) else { return };
            if r.url.trim().is_empty() {
                self.notice = Some(("Type the address to connect to first.".into(), true));
                return;
            }
            let mut wire = r.wire(&c.resolved(self.env()));
            let sio = (r.kind == Kind::SocketIo).then(|| {
                let (url, namespace) = wire.as_ref().map_or_else(|_| Default::default(), |w| crate::socketio::address(&w.url));
                if let Ok(w) = &mut wire {
                    w.url = url;
                }
                (namespace, 1)
            });
            // MQTT's user and password: the Auth tab's Basic, as the request's Authorization carries it.
            let login = wire.as_ref().ok().and_then(|w| w.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("authorization")).and_then(|(_, v)| v.strip_prefix("Basic ")).and_then(|b| {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.decode(b.trim()).ok()
            }).and_then(|b| String::from_utf8(b).ok()));
            let mqtt = (r.kind == Kind::Mqtt).then(|| (filters(&r.subscribe), r.mqtt.clone()));
            if let (Some(_), Ok(w)) = (&mqtt, &mut wire) {
                w.url = crate::mqtt::address(&w.url);
                w.headers.clear();
            }
            // AMQP logs in as guest without a user, as RabbitMQ's own does on localhost.
            let mut amqp = None;
            if let (Kind::Amqp, Ok(w)) = (r.kind, &mut wire) {
                // amqp://user:pass@host stands in when Basic auth gives no login.
                let from_url = w.url.split_once("://").map_or(w.url.as_str(), |(_, r)| r).split('/').next().and_then(|h| h.rsplit_once('@')).map(|(u, _)| crate::curl::decode(&u.replace('+', "%2B")));
                let (url, vhost) = crate::amqp::address(&w.url);
                w.url = url;
                w.headers.clear();
                let (user, password) = login.as_deref().or(from_url.as_deref()).map_or(("guest", "guest"), |l| l.split_once(':').unwrap_or((l, "")));
                amqp = Some(crate::amqp::Session::new(&vhost, user, password, filters(&r.subscribe)));
            }
            // Kafka logs in by SASL PLAIN only with a user; most local brokers take none.
            let mut kafka = None;
            if let (Kind::Kafka, Ok(w)) = (r.kind, &mut wire) {
                w.url = crate::kafka::address(&w.url);
                w.headers.clear();
                let login = login.as_deref().map(|l| l.split_once(':').unwrap_or((l, ""))).map(|(u, p)| (u.to_owned(), p.to_owned()));
                kafka = Some(crate::kafka::Session::new(login, filters(&r.subscribe), r.kafka.from_start));
            }
            let i = match self.live.iter().position(|(o, _)| *o == open) {
                Some(i) => i,
                None => {
                    self.live.push((open, Live::default()));
                    self.live.len() - 1
                }
            };
            let l = &mut self.live[i].1;
            l.lines.clear();
            l.ready = false;
            l.started = Some(std::time::Instant::now());
            l.sio = sio;
            let hello = amqp.as_ref().map(|(_, h)| h.clone()).or_else(|| kafka.as_ref().map(|(_, h)| h.clone()));
            l.amqp = amqp.map(|(s, _)| (s, std::time::Instant::now()));
            l.kafka = kafka.map(|(s, _)| s);
            let options = mqtt.as_ref().map(|(_, o)| o.clone());
            l.mqtt = mqtt.map(|(filters, o)| Mqtt { buf: Vec::new(), filters, last: std::time::Instant::now(), next_id: 1, keep_alive: o.keep_alive() });
            let opened = wire.and_then(|w| {
                let headers: Vec<http::Header> = w.headers.into_iter().map(|(name, value)| http::Header { name, value }).collect();
                streams::open(&w.url, &headers)
            });
            match opened {
                Ok(id) => {
                    l.id = Some(id);
                    // CONNECT goes at once: Portix sends it as soon as the connection is up.
                    if let Some(h) = &hello
                        && let Err(e) = streams::send(id, &b64(h))
                    {
                        let at = l.ns();
                        l.lines.push(("error".into(), at, e));
                    }
                    if let Some(o) = &options {
                        let client = if o.client_id.trim().is_empty() {
                            let mut bytes = [0u8; 4];
                            let _ = getrandom::getrandom(&mut bytes);
                            format!("portix-{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
                        } else {
                            o.client_id.trim().to_owned()
                        };
                        let login = login.as_deref().map(|l| l.split_once(':').unwrap_or((l, "")));
                        let will = (!o.will_topic.trim().is_empty()).then(|| crate::mqtt::Will { topic: o.will_topic.trim(), message: o.will_message.as_bytes(), qos: o.will_qos, retain: o.will_retain });
                        if let Err(e) = streams::send(id, &b64(&crate::mqtt::connect(&client, login, o.keep_alive(), !o.keep_session, will.as_ref()))) {
                            let at = l.ns();
                            l.lines.push(("error".into(), at, e));
                        }
                    }
                }
                Err(e) => {
                    let at = l.ns();
                    l.lines.push(("error".into(), at, e));
                }
            }
        }

        /// Consumes, on the open AMQP connection, from the Message tab's queues not consumed from yet.
        fn amqp_consume(&mut self) {
            let Some(open) = self.current() else { return };
            let wanted = self.request(open).map(|(_, r)| filters(&r.subscribe)).unwrap_or_default();
            if wanted.is_empty() {
                self.notice = Some(("Type a queue to consume from first.".into(), true));
                return;
            }
            let Some((_, l)) = self.live.iter_mut().find(|(o, l)| *o == open && l.id.is_some()) else { return };
            let (Some(id), Some((s, last))) = (l.id, l.amqp.as_mut()) else { return };
            let bytes = s.consume(&wanted);
            if bytes.is_empty() {
                return;
            }
            *last = std::time::Instant::now();
            if let Err(e) = streams::send(id, &b64(&bytes)) {
                let at = l.ns();
                l.lines.push(("error".into(), at, e));
            }
        }

        /// Consumes, on the open Kafka connection, from the Message tab's topics not consumed from yet.
        fn kafka_consume(&mut self) {
            let Some(open) = self.current() else { return };
            let (wanted, from_start) = self.request(open).map(|(_, r)| (filters(&r.subscribe), r.kafka.from_start)).unwrap_or_default();
            if wanted.is_empty() {
                self.notice = Some(("Type a topic to consume from first.".into(), true));
                return;
            }
            let Some((_, l)) = self.live.iter_mut().find(|(o, l)| *o == open && l.id.is_some()) else { return };
            let (Some(id), Some(s)) = (l.id, l.kafka.as_mut()) else { return };
            s.from_start = from_start;
            let bytes = s.consume(&wanted);
            if !bytes.is_empty()
                && let Err(e) = streams::send(id, &b64(&bytes))
            {
                let at = l.ns();
                l.lines.push(("error".into(), at, e));
            }
        }

        /// Subscribes the open MQTT connection to the Message tab's topics.
        fn mqtt_subscribe(&mut self) {
            let Some(open) = self.current() else { return };
            let wanted = self.request(open).map(|(_, r)| filters(&r.subscribe)).unwrap_or_default();
            let Some((_, l)) = self.live.iter_mut().find(|(o, l)| *o == open && l.id.is_some()) else { return };
            let (Some(id), Some(m)) = (l.id, l.mqtt.as_mut()) else { return };
            if wanted.is_empty() {
                self.notice = Some(("Type a topic to subscribe to first.".into(), true));
                return;
            }
            let packet = crate::mqtt::subscribe(m.next_id, &wanted);
            m.next_id = m.next_id.wrapping_add(1).max(1);
            m.filters = wanted;
            m.last = std::time::Instant::now();
            if let Err(e) = streams::send(id, &b64(&packet)) {
                let at = l.ns();
                l.lines.push(("error".into(), at, e));
            }
        }

        /// Sends the Message tab's text on the open WebSocket.
        fn ws_send(&mut self) {
            let Some(open) = self.current() else { return };
            let (text, event) = self.request(open).map(|(_, r)| (r.body.clone(), r.event.trim().to_owned())).unwrap_or_default();
            let kind = self.request(open).map(|(_, r)| r.kind);
            let retain = self.request(open).is_some_and(|(_, r)| r.retain);
            let qos = self.request(open).map_or(0, |(_, r)| r.qos.min(2));
            let exchange = self.request(open).map(|(_, r)| r.exchange.trim().to_owned()).unwrap_or_default();
            let record = self.request(open).map(|(_, r)| (r.kafka.clone(), r.headers.iter().filter(|h| h.on && !h.key.is_empty()).map(|h| (h.key.clone(), h.value.clone())).collect::<Vec<_>>()));
            if kind == Some(Kind::Kafka) && event.is_empty() {
                self.notice = Some(("Type the topic to produce to first.".into(), true));
                return;
            }
            let partition = match record.as_ref().map(|(k, _)| k.partition.trim()).filter(|p| !p.is_empty()) {
                None => None,
                Some(p) => match p.parse::<i32>() {
                    Ok(n) if n >= 0 => Some(n),
                    _ => {
                        self.notice = Some(("The partition is a number from 0, or empty to pick one.".into(), true));
                        return;
                    }
                },
            };
            if kind == Some(Kind::Amqp) && event.is_empty() && exchange.is_empty() {
                self.notice = Some(("Type the routing key, a queue's name for the default exchange, first.".into(), true));
                return;
            }
            if kind == Some(Kind::Mqtt) && event.is_empty() {
                self.notice = Some(("Type the topic to publish on first.".into(), true));
                return;
            }
            if text.is_empty() && !matches!(kind, Some(Kind::SocketIo | Kind::Mqtt | Kind::Amqp | Kind::Kafka)) {
                self.notice = Some(("Type a message to send first.".into(), true));
                return;
            }
            let Some((_, l)) = self.live.iter_mut().find(|(o, l)| *o == open && l.id.is_some()) else {
                self.notice = Some(("Connect first, then send.".into(), true));
                return;
            };
            let at = l.ns();
            // Socket.IO's event without a name is `message`, as its `send()` makes it.
            if l.amqp.as_ref().is_some_and(|(s, _)| !s.is_open()) || l.kafka.as_ref().is_some_and(|s| !s.is_open()) {
                self.notice = Some((format!("Still connecting: {} once it says Connected.", if l.kafka.is_some() { "produce" } else { "publish" }), true));
                return;
            }
            let (frame, shown) = match &mut l.sio {
                _ if l.kafka.is_some() => {
                    let Some(s) = &mut l.kafka else { return };
                    let (k, headers) = record.unwrap_or_default();
                    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
                    let key = (!k.key.is_empty()).then_some(k.key.as_bytes());
                    let bytes = s.produce(&event, key, partition, text.as_bytes(), &headers, !k.no_acks, now_ms);
                    let to = partition.map_or(event.clone(), |p| format!("{event}/{p}"));
                    let key = if k.key.is_empty() { String::new() } else { format!(" key {}", k.key) };
                    let acks = if k.no_acks { " (no acks)" } else { "" };
                    (b64(&bytes), format!("{to}{key}{acks}:{}", if text.trim().is_empty() { String::new() } else { format!(" {}", text.trim()) }))
                }
                _ if l.amqp.is_some() => {
                    let Some((s, last)) = &mut l.amqp else { return };
                    *last = std::time::Instant::now();
                    let to = if exchange.is_empty() { event.clone() } else if event.is_empty() { exchange.clone() } else { format!("{exchange} \u{2192} {event}") };
                    let shown = format!("{to}:{}", if text.trim().is_empty() { String::new() } else { format!(" {}", text.trim()) });
                    (b64(&s.publish(&exchange, &event, text.as_bytes())), shown)
                }
                _ if l.mqtt.is_some() => {
                    let Some(m) = &mut l.mqtt else { return };
                    m.last = std::time::Instant::now();
                    let pid = m.next_id;
                    if qos > 0 {
                        m.next_id = m.next_id.wrapping_add(1).max(1);
                    }
                    let how = match (qos, retain) {
                        (0, false) => String::new(),
                        (0, true) => " (retained)".into(),
                        (q, r) => format!(" (QoS {q}{}, packet {pid})", if r { ", retained" } else { "" }),
                    };
                    let shown = format!("{event}{how}:{}", if text.trim().is_empty() { String::new() } else { format!(" {}", text.trim()) });
                    (b64(&crate::mqtt::publish(&event, text.as_bytes(), retain, qos, pid)), shown)
                }
                Some((namespace, ack)) => {
                    let event = if event.is_empty() { "message".to_owned() } else { event };
                    let frame = crate::socketio::emit(namespace, *ack, &event, &text);
                    let shown = format!("{event} (ack {ack}):{}", if text.trim().is_empty() { String::new() } else { format!(" {}", text.trim()) });
                    *ack += 1;
                    (frame, shown)
                }
                None => (text.clone(), text),
            };
            match streams::send(l.id.unwrap_or_default(), &frame) {
                Ok(()) => l.lines.push(("sent".into(), at, shown)),
                Err(e) => l.lines.push(("error".into(), at, e)),
            }
        }

        /// What the open connections brought since the last look: waits a moment on the first, for the next to come.
        // ponytail: one read about every 300 ms; a message shows up to that late.
        fn poll(&mut self) {
            // Answers that came, each into its tab and the history.
            let mut i = 0;
            while i < self.sending.len() {
                let wait = if i == 0 && !self.live.iter().any(|(_, l)| l.id.is_some()) { 100 } else { 0 };
                let Some(got) = http::answer(self.sending[i].1, wait) else {
                    i += 1;
                    continue;
                };
                let (open, _, p, kept, _, post) = self.sending.remove(i);
                let mut answer = finish(&p, got);
                // A scripted send's post-response scripts run on the answer, as `scripted_send`'s do.
                let changed = post.and_then(|post| {
                    let mut variables = post.variables;
                    if let Ok(a) = &mut answer {
                        let got = script::Got { code: a.status, millis: a.millis, headers: a.headers.clone(), body: a.body.clone() };
                        let scripts: Vec<&str> = post.scripts.iter().map(String::as_str).collect();
                        let ran = script::run(&scripts, variables, post.request, Some(got), &post.ctx);
                        variables = ran.variables;
                        a.tests = ran.tests;
                        ran.console.iter().for_each(|l| host::log(l));
                        if let Some(e) = ran.error {
                            host::error(&format!("Post-response script failed: {e}"));
                        }
                    }
                    (variables != post.before).then_some(variables)
                });
                if let Ok(a) = &answer {
                    cookies::take(&mut self.jar, &a.url, &a.headers, now());
                }
                self.history.insert(0, model::Sent { at: now(), request: kept, status: answer.as_ref().ok().map(|a| a.status) });
                self.history.truncate(HISTORY_MAX);
                self.save_kept();
                if let Some(v) = changed {
                    self.take_variables(open, v);
                }
                if let (Open::Request(ci, ri), Some(run)) = (open, &self.run)
                    && run.ci == ci
                    && run.going.is_some_and(|(r, _)| r == ri)
                {
                    let name = self.collections[ci].1.requests.get(ri).map_or(String::new(), |r| r.name.clone());
                    self.run_took(ri, name, answer.as_ref());
                }
                self.answer_to(open, answer);
            }
            let mut wait = 300;
            for (_, l) in &mut self.live {
                let Some(id) = l.id else { continue };
                // AMQP's heartbeat: one when nothing went for half of it.
                if let Some((s, last)) = &mut l.amqp
                    && s.heartbeat > 0
                    && last.elapsed().as_secs() >= u64::from(s.heartbeat) / 2
                {
                    *last = std::time::Instant::now();
                    let _ = streams::send(id, &b64(&crate::amqp::Session::heartbeat_frame()));
                }
                // MQTT's keep-alive: a ping when nothing went for two thirds of it.
                if let Some(q) = &mut l.mqtt
                    && q.keep_alive > 0
                    && q.last.elapsed().as_millis() >= u128::from(q.keep_alive) * 2000 / 3
                {
                    q.last = std::time::Instant::now();
                    let _ = streams::send(id, &b64(&crate::mqtt::PING));
                }
                // Kafka's topics asked for again once a new one has its leader.
                if let Some(s) = &mut l.kafka {
                    let due = s.tick();
                    if !due.is_empty() {
                        let _ = streams::send(id, &b64(&due));
                    }
                }
                let taken = streams::take(id, wait);
                let nanos = streams::take_nanos();
                for (n, m) in taken.into_iter().enumerate() {
                    let at = nanos.get(n).copied().unwrap_or(u64::from(m.at) * 1_000_000);
                    let done = matches!(m.kind.as_str(), "close" | "error");
                    if let Some(s) = &mut l.kafka
                        && matches!(m.kind.as_str(), "open" | "bytes")
                    {
                        use base64::Engine;
                        let bytes = base64::engine::general_purpose::STANDARD.decode(&m.text).unwrap_or_default();
                        let (back, events) = s.feed(&bytes);
                        if !back.is_empty() {
                            let _ = streams::send(id, &b64(&back));
                        }
                        let mut end = false;
                        for e in events {
                            match e {
                                crate::kafka::Event::Line(k, t) => l.lines.push((k.into(), at, t)),
                                crate::kafka::Event::Ended => end = true,
                            }
                        }
                        if end {
                            streams::close(id);
                            l.id = None;
                            break;
                        }
                        continue;
                    }
                    if let Some((s, last)) = &mut l.amqp
                        && matches!(m.kind.as_str(), "open" | "bytes")
                    {
                        use base64::Engine;
                        let bytes = base64::engine::general_purpose::STANDARD.decode(&m.text).unwrap_or_default();
                        let (back, events) = s.feed(&bytes);
                        if !back.is_empty() {
                            *last = std::time::Instant::now();
                            let _ = streams::send(id, &b64(&back));
                        }
                        let mut end = false;
                        for e in events {
                            match e {
                                crate::amqp::Event::Line(k, t) => l.lines.push((k.into(), at, t)),
                                crate::amqp::Event::Ended => end = true,
                            }
                        }
                        if end {
                            streams::close(id);
                            l.id = None;
                            break;
                        }
                        continue;
                    }
                    if let Some(q) = &mut l.mqtt
                        && matches!(m.kind.as_str(), "open" | "bytes")
                    {
                        use base64::Engine;
                        q.buf.extend(base64::engine::general_purpose::STANDARD.decode(&m.text).unwrap_or_default());
                        let mut end = false;
                        for read in crate::mqtt::take(&mut q.buf) {
                            match read {
                                crate::mqtt::Read::Connected => {
                                    l.lines.push(("open".into(), at, "Connected to the broker".into()));
                                    if !q.filters.is_empty() {
                                        let packet = crate::mqtt::subscribe(q.next_id, &q.filters);
                                        q.next_id = q.next_id.wrapping_add(1).max(1);
                                        let _ = streams::send(id, &b64(&packet));
                                    }
                                }
                                crate::mqtt::Read::Subscribed(taken) => {
                                    let (ok, refused): (Vec<_>, Vec<_>) = q.filters.iter().zip(taken.iter().chain(std::iter::repeat(&true))).partition(|(_, t)| **t);
                                    if !ok.is_empty() {
                                        l.lines.push(("open".into(), at, format!("Subscribed to {}", ok.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", "))));
                                    }
                                    if !refused.is_empty() {
                                        l.lines.push(("error".into(), at, format!("The broker refused {}", refused.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", "))));
                                    }
                                }
                                crate::mqtt::Read::Message { topic, payload, retained, ack } => {
                                    if let Some(ack) = ack {
                                        let _ = streams::send(id, &b64(&ack));
                                    }
                                    l.lines.push(("event".into(), at, format!("{topic}{}: {payload}", if retained { " (retained)" } else { "" })));
                                }
                                crate::mqtt::Read::Delivered(pid, qos) => l.lines.push(("ack".into(), at, format!("The broker has packet {pid} (QoS {qos})"))),
                                crate::mqtt::Read::Reply(packet) => {
                                    let _ = streams::send(id, &b64(&packet));
                                }
                                crate::mqtt::Read::Line(k, t) => {
                                    l.lines.push((k.into(), at, t));
                                    end = true;
                                }
                                crate::mqtt::Read::Quiet => {}
                            }
                        }
                        if end {
                            streams::close(id);
                            l.id = None;
                            break;
                        }
                        continue;
                    }
                    // Socket.IO's handshake and pings are answered here; its events show as lines.
                    if let Some((namespace, _)) = &l.sio
                        && matches!(m.kind.as_str(), "open" | "text")
                    {
                        match crate::socketio::read(namespace, &m.text) {
                            _ if m.kind == "open" => {}
                            crate::socketio::Read::Answer(a) => {
                                if let Err(e) = streams::send(id, &a) {
                                    l.lines.push(("error".into(), at, e));
                                }
                            }
                            // A refused namespace or the server leaving ends the connection too.
                            crate::socketio::Read::Line(k, t) => {
                                l.lines.push((k.into(), at, t));
                                if matches!(k, "close" | "error") {
                                    streams::close(id);
                                    l.id = None;
                                    break;
                                }
                            }
                            crate::socketio::Read::Quiet => {}
                        }
                        continue;
                    }
                    l.lines.push((m.kind, at, m.text));
                    if done {
                        streams::close(id);
                        l.id = None;
                    }
                }
                wait = 0;
                l.ready |= l.lines.iter().any(|(k, ..)| k == "open");
                let over = l.lines.len().saturating_sub(LINES_MAX);
                l.lines.drain(..over);
            }
        }

        /// The request as the history keeps it: the collection's auth and variables filled in, the
        /// environment's left to the one in use when it is opened again.
        fn kept(&self, c: &Collection, r: &Request) -> Request {
            let mut k = r.clone();
            if k.auth == Auth::Inherit {
                k.auth = c.auth.clone();
            }
            let env = self.env().map(|e| e.variables.as_slice()).unwrap_or_default();
            // A secret's value is not written into the history.
            let own: Vec<Kv> = c.variables.iter().filter(|v| !v.secret && !env.iter().any(|e| e.on && e.key == v.key)).cloned().collect();
            Request { examples: Vec::new(), folder: Vec::new(), pre_script: String::new(), post_script: String::new(), ..k.filled(&own) }
        }

        /// The answer in front, kept as an example of its saved request, which then opens.
        fn keep_example(&mut self) {
            let Some(Open::Request(ci, ri)) = self.current() else { return };
            let Some(Some(Ok(a))) = self.active.map(|i| &self.tabs[i].1) else { return };
            let r = &self.collections[ci].1.requests[ri];
            let name = (1..).map(|n| if n == 1 { "Example".to_owned() } else { format!("Example {n}") }).find(|n| !r.examples.iter().any(|x| x.name == *n)).unwrap_or_default();
            let kv = |hs: &[(String, String)]| hs.iter().map(|(k, v)| Kv::new(k, v)).collect();
            let x = model::Example { name, method: r.method.clone(), url: r.url.clone(), headers: r.headers.clone(), body: r.body.clone(), status: a.status, response_headers: kv(&a.headers), response: a.body.clone() };
            self.collections[ci].1.requests[ri].examples.push(x);
            let ei = self.collections[ci].1.requests[ri].examples.len() - 1;
            self.save(ci);
            self.open(Open::Example(ci, ri, ei));
        }

        /// Stops waiting for the request in front; it ends as cancelled.
        fn cancel_send(&mut self) {
            if let Some(at) = self.current().and_then(|o| self.sending.iter().position(|s| s.0 == o)) {
                let (open, id, ..) = self.sending.remove(at);
                http::cancel(id);
                self.answer_to(open, Err("Cancelled.".into()));
            }
        }

        fn send(&mut self) {
            let Some(open) = self.current() else { return };
            match self.start_send(open) {
                Some(Ok(())) => {}
                Some(Err(e)) => self.answer_to(open, Err(e)),
                None => {
                    let Some(answer) = self.send_one(open) else { return };
                    self.answer_to(open, answer);
                }
            }
        }

        /// Shows `answer` in the tab of `open`, if it is still open.
        fn answer_to(&mut self, open: Open, answer: Result<Answer, String>) {
            if let Some((_, a)) = self.tabs.iter_mut().find(|(o, _)| *o == open) {
                *a = Some(answer);
            }
        }

        /// Starts an HTTP or GraphQL request, its scripts around it, while the page goes on; `poll`
        /// takes the answer. None for any other kind, which `send_one` sends while the page waits.
        // ponytail: gRPC still waits; it would need a call the host answers later.
        fn start_send(&mut self, open: Open) -> Option<Result<(), String>> {
            let (_, r) = self.request(open)?;
            if !matches!(r.kind, Kind::Http | Kind::Graphql) {
                return None;
            }
            if let Some(e) = self.refused(open) {
                return Some(Err(e));
            }
            if let Err(e) = self.token(open, false) {
                return Some(Err(e));
            }
            let Some((c, r)) = self.request(open) else { return Some(Err("The request is gone.".into())) };
            let kept = self.kept(c, r);
            let resolved = c.resolved(self.env());
            // Pre-request scripts run now; the request they leave goes as any other.
            let scripted = c.scripts(r, false).into_iter().chain(c.scripts(r, true)).any(|s| !s.trim().is_empty());
            let ready = if scripted {
                let env = self.env().map(|e| e.name.clone()).unwrap_or_default();
                let ctx = script::Ctx::new(&r.name, &env, script_send);
                let scripts = c.scripts(r, true).into_iter().map(str::to_owned).collect();
                match script::prepare(&resolved, r, &ctx) {
                    Ok((c2, r2, pre)) => {
                        pre.console.iter().for_each(|l| host::log(l));
                        let post = Post { scripts, variables: c2.variables.clone(), request: pre.request, ctx, before: resolved.variables.clone() };
                        Ok((c2, r2, Some(post)))
                    }
                    Err((e, logged)) => {
                        logged.iter().for_each(|l| host::log(l));
                        host::error(&e);
                        Err(e)
                    }
                }
            } else {
                Ok((resolved, r.clone(), None))
            };
            let started = ready.and_then(|(c2, r2, post)| prepare(&c2, &r2, &self.jar).and_then(|p| http::start_over(&p.wire, &p.settings, p.payload.as_ref(), p.version).map(|id| (id, p, post))));
            Some(started.map(|(id, p, post)| self.sending.push((open, id, p, kept, std::time::Instant::now(), post))))
        }

        /// The gRPC schema of the request `open` shows, kept for the session; `again` asks anew.
        fn pool(&mut self, open: Open, again: bool) -> Result<prost_reflect::DescriptorPool, String> {
            let (c, r) = self.request(open).ok_or("The request is gone.")?;
            let key = pool_key(r);
            if let Some(Ok(p)) = self.pools.get(&key).filter(|_| !again) {
                return Ok(p.clone());
            }
            let got = match &r.proto {
                Some(text) if text.trim().is_empty() => Err("Import or paste a .proto file in the Definition tab.".into()),
                Some(text) => grpc::compile(text),
                None if r.url.trim().is_empty() => Err("Type the server's address first, then use server reflection.".into()),
                None => reflect(&c.resolved(self.env()), r),
            };
            // A new schema may not have the method chosen: the first one it has.
            if let Ok(p) = &got {
                let methods = grpc::methods(p);
                if methods.is_empty() {
                    self.pools.insert(key, Err("The schema has no services.".into()));
                    return Err("The schema has no services.".into());
                }
                if self.request(open).is_some_and(|(_, r)| !methods.contains(&r.rpc)) {
                    self.edit(|r| r.rpc = methods[0].clone());
                }
            }
            self.pools.insert(key, got.clone());
            got
        }

        /// Why `open` is not sent: it runs scripts that came into its collection's folder
        /// from outside Portix and are not trusted yet. It asks about them. Every way out,
        /// waiting or not, Send or the Runner, goes through here.
        fn refused(&mut self, open: Open) -> Option<String> {
            let Open::Request(ci, _) = open else { return None };
            let n = self.untrusted(ci, self.request(open)?.1);
            (n > 0).then(|| {
                self.trusting = Some(ci);
                format!("Not sent: it runs {n} script{} from its collection's folder that you have not trusted yet.", if n == 1 { "" } else { "s" })
            })
        }

        /// Sends the request `open` shows, with its scripts, and keeps it in the history; none when it is not a request.
        fn send_one(&mut self, open: Open) -> Option<Result<Answer, String>> {
            if let Some(e) = self.refused(open) {
                return Some(Err(e));
            }
            if let Err(e) = self.token(open, false) {
                return Some(Err(e));
            }
            if self.request(open)?.1.kind == Kind::Grpc {
                let answer = self.pool(open, false).and_then(|pool| {
                    let (c, r) = self.request(open).ok_or("The request is gone.")?;
                    grpc_send(&c.resolved(self.env()), r, &pool)
                });
                let (_, r) = self.request(open)?;
                let request = Request { examples: Vec::new(), folder: Vec::new(), ..r.clone() };
                self.history.insert(0, model::Sent { at: now(), request, status: answer.as_ref().ok().and_then(|a| a.grpc).map(|c| c as u16) });
                self.history.truncate(HISTORY_MAX);
                self.save_kept();
                return Some(answer);
            }
            let (c, r) = self.request(open)?;
            let r = r.clone();
            let kept = self.kept(c, &r);
            // Without scripts, a request goes as it always has.
            let scripted = c.scripts(&r, false).into_iter().chain(c.scripts(&r, true)).any(|s| !s.trim().is_empty());
            let c = c.resolved(self.env());
            let env = self.env().map(|e| e.name.clone()).unwrap_or_default();
            let (answer, variables) = if scripted { scripted_send(&c, &r, &env, &self.jar) } else { (fetch(&c, &r, &self.jar), None) };
            if let Ok(a) = &answer {
                cookies::take(&mut self.jar, &a.url, &a.headers, now());
            }
            self.history.insert(0, model::Sent { at: now(), request: kept, status: answer.as_ref().ok().map(|a| a.status) });
            self.history.truncate(HISTORY_MAX);
            self.save_kept();
            if let Some(v) = variables {
                self.take_variables(open, v);
            }
            Some(answer)
        }

        /// Variables a script changed, back into the environment in use or the collection.
        fn take_variables(&mut self, open: Open, v: Vec<Kv>) {
            let name = self.environment.clone();
            let env = self.environments.iter_mut().find(|e| e.name == name);
            let had_env = env.is_some();
            match open {
                Open::Request(ci, _) => self.collections[ci].1.take_back(env, v),
                _ => self.drafts.take_back(env, v),
            }
            if let Open::Request(ci, _) = open {
                self.save(ci);
            }
            if had_env {
                self.save_envs();
            }
        }

        /// Starts running the requests of collection `ci` under `folder`, and shows the runner.
        fn start_run(&mut self, ci: usize, folder: Vec<String>) {
            let Some((_, c)) = self.collections.get(ci) else { return };
            let order = c.run_order(&folder);
            if order.is_empty() {
                self.notice = Some(("There are no requests to run there.".into(), false));
                return;
            }
            self.run = Some(Run { ci, folder, order, ran: Vec::new(), running: true, going: None });
            self.open(Open::Runner);
        }

        /// Sends the run's next request; the page then asks for the one after.
        fn run_next(&mut self) {
            let Some(run) = self.run.as_ref().filter(|r| r.running && r.going.is_none()) else { return };
            let (ci, at) = (run.ci, run.ran.len());
            let next = run.order.get(at).copied().filter(|ri| self.collections.get(ci).is_some_and(|(_, c)| *ri < c.requests.len()));
            let Some(ri) = next else {
                if let Some(run) = &mut self.run {
                    run.running = false;
                }
                return;
            };
            let name = self.collections[ci].1.requests[ri].name.clone();
            // Out while the page goes on, its time counting; `poll` brings the answer to `ran`.
            let answer = match self.start_send(Open::Request(ci, ri)) {
                Some(Ok(())) => {
                    if let Some(run) = &mut self.run {
                        run.going = Some((ri, std::time::Instant::now()));
                    }
                    return;
                }
                Some(Err(e)) => Err(e),
                None => self.send_one(Open::Request(ci, ri)).unwrap_or_else(|| Err("The request is gone.".into())),
            };
            self.run_took(ri, name, answer.as_ref());
        }

        /// Puts the answer to the run's request `ri` in its results.
        fn run_took(&mut self, ri: usize, name: String, answer: Result<&Answer, &String>) {
            let Some(run) = &mut self.run else { return };
            let ran = match answer {
                Ok(a) => Ran { ri, name, status: Ok(a.status), nanos: if a.nanos > 0 { a.nanos } else { u64::from(a.millis) * 1_000_000 }, tests: a.tests.clone() },
                Err(e) => Ran { ri, name, status: Err(e.clone()), nanos: 0, tests: Vec::new() },
            };
            run.going = None;
            run.ran.push(ran);
            run.running = run.running && run.ran.len() < run.order.len();
        }

        fn runner_page(&self, main: &mut Vec<Node>, run: &Run) {
            let Some((_, c)) = self.collections.get(run.ci) else { return };
            let place = std::iter::once(c.name.clone()).chain(run.folder.iter().cloned()).collect::<Vec<_>>().join(" / ");
            main.push(Node::text(format!("Run {place}"), TextStyle::Title));
            let env = self.env().map_or("no environment".to_owned(), |e| format!("the {} environment", e.name));
            let n = run.order.len();
            main.push(Node::text(format!("{n} request{} in the order of the list, with {env}.", if n == 1 { "" } else { "s" }), TextStyle::Muted));
            let button = if run.running {
                Node::Button { id: "run-stop".into(), label: "Stop".into(), primary: false }
            } else {
                Node::Button { id: "run-start".into(), label: if run.ran.is_empty() { "Run".into() } else { "Run again".into() }, primary: true }
            };
            let tests: Vec<&script::Test> = run.ran.iter().flat_map(|r| &r.tests).collect();
            let failed = tests.iter().filter(|t| !t.passed).count();
            let bad = |r: &Ran| r.status.as_ref().map_or(true, |s| *s >= 400) || r.tests.iter().any(|t| !t.passed);
            let errors = run.ran.iter().filter(|r| bad(r)).count();
            // The one going out counts as it goes.
            let going = run.going.map_or(0, |(_, at)| at.elapsed().as_nanos() as u64);
            let nanos: u64 = run.ran.iter().map(|r| r.nanos).sum::<u64>() + going;
            let mut summary = format!("{} of {n} sent", run.ran.len());
            if errors > 0 {
                summary += &format!(" \u{b7} {errors} failed");
            }
            if !tests.is_empty() {
                summary += &format!(" \u{b7} {} of {} tests passed", tests.len() - failed, tests.len());
            }
            summary += &format!(" \u{b7} {}", model::took_ns(nanos));
            main.push(bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 12., ..Style::default() }, vec![button, label_node(&summary)], None, ""));
            let rows = run
                .order
                .iter()
                .enumerate()
                .map(|(i, ri)| match run.ran.get(i) {
                    Some(r) => {
                        let status = match &r.status {
                            Ok(s) => format!("{s} {}", model::reason(*s)),
                            Err(e) => e.clone(),
                        };
                        let passed = r.tests.iter().filter(|t| t.passed).count();
                        let tests = if r.tests.is_empty() { String::new() } else { format!("{passed} / {}", r.tests.len()) };
                        Row { id: i.to_string(), cells: vec![r.name.clone(), status, if r.status.is_ok() { model::took_ns(r.nanos) } else { String::new() }, tests], status: Some(if bad(r) { Status::Error } else { Status::Ok }) }
                    }
                    None => {
                        let name = c.requests.get(*ri).map_or(String::new(), |r| r.name.clone());
                        let now = run.running && i == run.ran.len();
                        let waiting = if now { "Sending\u{2026}" } else { "" };
                        let time = if now && going > 0 { model::took_ns(going) } else { String::new() };
                        Row { id: i.to_string(), cells: vec![name, waiting.into(), time, String::new()], status: Some(Status::Neutral) }
                    }
                })
                .collect();
            main.push(Node::Table { id: "run-results".into(), columns: ["Request", "Status", "Time", "Tests"].map(String::from).to_vec(), rows, selected: None, search: None, checked: None, copy: false });
            // What failed, by request, under the table.
            for r in &run.ran {
                for t in r.tests.iter().filter(|t| !t.passed) {
                    main.push(Node::text(format!("\u{00D7} {} \u{b7} {}: {}", r.name, t.name, t.message), TextStyle::Error));
                }
            }
        }

        /// A GraphQL request's Schema tab: fetch it, then its root fields to start a query from.
        fn schema_rows(&self, left: &mut Vec<Node>, url: &str) {
            let got = self.schemas.get(url.trim());
            let label = if got.is_some() { "Fetch again" } else { "Fetch schema" };
            let button = Node::Button { id: "schema-fetch".into(), label: label.into(), primary: got.is_none() };
            let note = match got {
                None => "Asks the server for its schema, with this request's headers and auth.".to_owned(),
                Some(Ok(s)) => format!("{} types. A click on a field puts a query for it in the Query tab.", s.types.len()),
                Some(Err(_)) => String::new(),
            };
            left.push(bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 12., ..Style::default() }, vec![button, Node::text(note, TextStyle::Muted)], None, ""));
            match got {
                Some(Err(e)) => left.push(Node::text(e.clone(), TextStyle::Error)),
                Some(Ok(s)) => {
                    let rows = s
                        .roots
                        .iter()
                        .enumerate()
                        .filter_map(|(op, root)| Some((op, root.as_deref()?)))
                        .flat_map(|(op, root)| {
                            s.fields(root).iter().map(move |f| {
                                let args = f.args.iter().map(|(n, t)| format!("{n}: {t}")).collect::<Vec<_>>().join(", ");
                                Row { id: format!("{op}:{}", f.name), cells: vec![f.name.clone(), args, f.ty.clone(), ["Query", "Mutation", "Subscription"][op].into()], status: None }
                            })
                        })
                        .collect();
                    left.push(Node::Table { id: "schema-fields".into(), columns: ["Field", "Arguments", "Returns", "Operation"].map(String::from).to_vec(), rows, selected: None, search: Some("Find a field".into()), checked: None, copy: false });
                }
                None => {}
            }
        }

        fn delete_request(&mut self, ci: usize, ri: usize) {
            if self.collections.get(ci).is_none_or(|(_, c)| ri >= c.requests.len()) {
                return;
            }
            let name = self.collections[ci].1.requests.remove(ri).name;
            self.forget(
                |o| matches!(o, Open::Request(c, r) | Open::Example(c, r, _) if c == ci && r == ri),
                |o| match o {
                    Open::Request(c, r) if c == ci && r > ri => Open::Request(c, r - 1),
                    Open::Example(c, r, e) if c == ci && r > ri => Open::Example(c, r - 1, e),
                    o => o,
                },
            );
            self.save(ci);
            self.notice = Some((format!("Deleted {name}."), false));
        }

        fn drop_collection(&mut self, ci: usize) {
            if ci >= self.collections.len() {
                return;
            }
            let home = self.in_home(ci);
            let (dir, c) = self.collections.remove(ci);
            match &mut self.run {
                Some(run) if run.ci == ci => {
                    self.run = None;
                    self.forget(|o| o == Open::Runner, |o| o);
                }
                Some(run) if run.ci > ci => run.ci -= 1,
                _ => {}
            }
            // The user's own folder stays as it is; only Portix's own goes.
            self.disk.remove(&dir);
            if home {
                let _ = folders::remove(&dir);
            }
            self.forget(
                |o| matches!(o, Open::Request(c, _) | Open::Settings(c) | Open::Folder(c, _) | Open::Example(c, ..) if c == ci),
                |o| match o {
                    Open::Request(c, r) if c > ci => Open::Request(c - 1, r),
                    Open::Example(c, r, e) if c > ci => Open::Example(c - 1, r, e),
                    Open::Settings(c) if c > ci => Open::Settings(c - 1),
                    Open::Folder(c, f) if c > ci => Open::Folder(c - 1, f),
                    o => o,
                },
            );
            self.sync_secrets();
            self.notice = Some(match self.save_list() {
                Ok(()) if home => (format!("Deleted {}.", c.name), false),
                Ok(()) => (format!("Removed {} from the list; its folder {} stays.", c.name, folder_name(&dir)), false),
                Err(e) => (format!("Could not save: {e}"), true),
            });
        }

        /// Adds the collection in folder `dir`, chosen by the user, to the list.
        fn open_folder(&mut self, dir: &str) {
            if let Some(ci) = self.collections.iter().position(|(d, _)| d == dir) {
                return self.open(Open::Settings(ci));
            }
            match self.read_collection(dir) {
                Ok(c) => {
                    self.missing.retain(|d| d != dir);
                    let name = c.name.clone();
                    self.collections.push((dir.to_owned(), c));
                    self.kept = self.secret_vars();
                    let ci = self.collections.len() - 1;
                    if let Err(e) = self.save_list() {
                        self.notice = Some((format!("Could not save: {e}"), true));
                    } else if self.notice.is_none() {
                        self.notice = Some((format!("Opened {name}."), false));
                    }
                    self.open(Open::Settings(ci));
                }
                Err(e) => self.notice = Some((format!("Could not open {}: {e}", folder_name(dir)), true)),
            }
        }

        /// Reads collection `ci` from its folder again, for changes made outside Portix.
        fn reload(&mut self, ci: usize) {
            let Some(dir) = self.collections.get(ci).map(|(d, _)| d.clone()) else { return };
            match self.read_collection(&dir) {
                Ok(c) => {
                    let name = c.name.clone();
                    self.collections[ci].1 = c;
                    self.kept = self.secret_vars();
                    // Tabs on what is no longer there close; the rest stay.
                    let c = &self.collections[ci].1;
                    let (requests, folders) = (c.requests.iter().map(|r| r.examples.len()).collect::<Vec<_>>(), c.folders.len());
                    self.forget(
                        |o| match o {
                            Open::Request(x, r) => x == ci && r >= requests.len(),
                            Open::Example(x, r, e) => x == ci && requests.get(r).is_none_or(|n| e >= *n),
                            Open::Folder(x, f) => x == ci && f >= folders,
                            _ => false,
                        },
                        |o| o,
                    );
                    if self.notice.is_none() {
                        self.notice = Some((format!("Reloaded {name}."), false));
                    }
                }
                Err(e) => self.notice = Some((format!("Could not reload {}: {e}", folder_name(&dir)), true)),
            }
        }

        /// Moves collection `ci` into a new folder in `parent`, chosen by the user.
        fn move_to(&mut self, ci: usize, parent: &str) {
            let Some((old, c)) = self.collections.get(ci) else { return };
            let (old, files) = (old.clone(), disk::split(&c.stored()));
            let dir = self.free_dir(parent, &c.name);
            if let Err(e) = write_tree(&dir, &[], &files) {
                self.notice = Some((format!("Could not move: {e}"), true));
                return;
            }
            // Portix's own copy goes whole; in a folder of the user's, only the files Portix wrote.
            let home = self.in_home(ci);
            let was = self.disk.remove(&old).unwrap_or_default();
            let _ = if home { folders::remove(&old) } else { write_tree(&old, &was, &[]) };
            self.disk.insert(dir.clone(), files);
            self.collections[ci].0 = dir.clone();
            // They were in Portix's own folder, where their import was asked about.
            if home {
                self.trust(ci, None, true);
            }
            self.sync_secrets();
            self.notice = Some(match self.save_list() {
                Ok(()) => (format!("Moved to the folder {}.", folder_name(&dir)), false),
                Err(e) => (format!("Could not save: {e}"), true),
            });
        }

        fn view(&self) -> Node {
            // One column with no gaps, so the sections sit close as Postman's do.
            let terms: Vec<_> = self.find.split_whitespace().map(str::to_lowercase).collect();
            let matches = |fields: &[&str]| terms.iter().all(|term| fields.iter().any(|field| field.to_lowercase().contains(term)));
            let mut side = vec![side_head(self.adding, self.requesting, &self.find, self.side_width >= WIDE_HEAD), section("side-collections", "Collections", !self.folded[0])];
            if self.folded[0] {
            } else if self.collections.is_empty() {
                side.push(Node::text("No collections yet.", TextStyle::Muted));
            } else {
                let items: Vec<TreeItem> = self
                    .collections
                    .iter()
                    .enumerate()
                    // With a search, a collection named so shows whole, else only the requests that match, in their folders.
                    .filter_map(|(ci, (_, c))| {
                        let whole = matches(&[&c.name]);
                        let matches = &matches;
                        let shown = move |r: &Request| {
                            whole || matches(&std::iter::once(r.name.as_str()).chain(std::iter::once(r.url.as_str())).chain(r.folder.iter().map(String::as_str)).collect::<Vec<_>>())
                        };
                        (whole || c.requests.iter().any(shown)).then_some((ci, c, shown))
                    })
                    .map(|(ci, c, shown)| {
                        let mut children = Vec::new();
                        let paste = self.clip.iter().map(|_| "Paste".to_owned());
                        let folder_menu: Vec<String> = ["Add request", "Run", "Duplicate", "Copy"].map(String::from).into_iter().chain(paste.clone()).collect();
                        for (ri, r) in c.requests.iter().enumerate().filter(|(_, r)| shown(r)) {
                            let (tag, tone) = tag(r);
                            // Its saved responses under it; with some, its line opens it and its caret folds them.
                            let examples: Vec<TreeItem> = r
                                .examples
                                .iter()
                                .enumerate()
                                .map(|(ei, x)| {
                                    let id = format!("{ci}/{ri}/e{ei}");
                                    let editing = self.renaming.as_deref() == Some(id.as_str());
                                    TreeItem { id, label: x.name.clone(), tag: "e.g.".into(), menu: ["Rename", "Delete"].map(String::from).to_vec(), editing, ..Default::default() }
                                })
                                .collect();
                            let opens = !examples.is_empty();
                            place(&mut children, ci, &r.folder, 0, TreeItem { id: format!("{ci}/{ri}"), label: r.name.clone(), tag: tag.into(), tone, tag_color: (r.kind == Kind::Http).then(|| method_color(&r.method)), children: examples, open: opens, opens, folds: opens, menu: ["Duplicate", "Copy", "Rename", "Delete"].map(String::from).to_vec(), drag: true, editing: self.renaming.as_deref() == Some(format!("{ci}/{ri}").as_str()), ..Default::default() }, &folder_menu);
                        }
                        sort(&mut children);
                        let id = format!("c{ci}");
                        let editing = self.renaming.as_deref() == Some(id.as_str());
                        TreeItem { id, label: c.name.clone(), children, open: true, opens: true, folds: true, editing, menu: ["Add request", "Run", "Share", "Duplicate", "Copy"].map(String::from).into_iter().chain(paste).chain(["Rename", "Move to folder…", "Reload", "Delete"].map(String::from)).collect(), menu_folder: vec!["Move to folder…".into()], ..Default::default() }
                    })
                    .collect();
                let selected = self.current().map(|o| match o {
                    Open::Request(ci, ri) => format!("{ci}/{ri}"),
                    Open::Example(ci, ri, ei) => format!("{ci}/{ri}/e{ei}"),
                    Open::Settings(ci) => format!("c{ci}"),
                    Open::Folder(ci, fi) => self.collections.get(ci).and_then(|(_, c)| c.folders.get(fi)).map_or(String::new(), |f| format!("{ci}/f/{}", f.path.join("/"))),
                    Open::Draft(_) | Open::Environment(_) | Open::Runner => String::new(),
                });
                if items.is_empty() {
                    side.push(Node::text(format!("No collection, folder or request matches \"{}\".", self.find.trim()), TextStyle::Muted));
                }
                let mut items = items;
                iconed(&mut items);
                let mut items = items;
                self.shut_folds(&mut items);
                side.push(Node::Tree { id: "tree".into(), items, selected, fold: Some("tree-fold".into()) });
            }
            side.push(rule());
            side.push(section("side-environments", "Environments", !self.folded[1]));
            if !self.folded[1] {
                if self.environments.is_empty() {
                    side.push(Node::text("No environments yet. One holds variables such as a base URL for Dev or Prod.", TextStyle::Muted));
                }
                let shown: Vec<_> = self.environments.iter().enumerate().filter(|(_, e)| matches(&[&e.name])).collect();
                if shown.is_empty() && !self.environments.is_empty() {
                    side.push(Node::text("No environment matches.", TextStyle::Muted));
                }
                for (i, e) in shown {
                    let open = self.current() == Some(Open::Environment(i));
                    let style = Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Between), padding_x: 22., padding_y: 6., radius: 4., background: open.then_some(Token::Selected), hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() };
                    let name = Node::Label { text: e.name.clone(), style: Style { text_size: Some(TextSize::Sm), ..Style::default() }, marks: vec![] };
                    // The one in use has a tick, as Postman's has.
                    let used = (e.name == self.environment).then(|| Node::Icon { name: "check".into(), color: Some(Token::Accent), size: Some(14.) });
                    side.push(bx(style, std::iter::once(name).chain(used).collect(), Some("env-open"), &i.to_string()));
                }
            }
            side.push(rule());
            side.push(section("side-history", "History", !self.folded[2]));
            if !self.folded[2] {
                // Newest first, under how long ago they went, by the request's title, as
                // the collections show it; a click opens a copy to send again.
                let menu = ["Delete", "Clear history"].map(String::from).to_vec();
                let mut groups: Vec<TreeItem> = Vec::new();
                for (i, s) in self.history.iter().enumerate().filter(|(_, s)| matches(&[&s.request.url, &s.request.name])) {
                    let (tag, tone) = tag(&s.request);
                    let label = match &s.request {
                        // gRPC by its service and method: the address is the same for all of them.
                        r if r.kind == Kind::Grpc && !r.rpc.is_empty() => r.rpc.rsplit('.').next().unwrap_or_default().to_owned(),
                        r if !r.name.trim().is_empty() => r.name.clone(),
                        r => model::short(&r.url),
                    };
                    let when = ago(now().saturating_sub(s.at));
                    if groups.last().is_none_or(|g| g.label != when) {
                        groups.push(TreeItem { id: format!("g{}", groups.len()), label: when.into(), open: true, opens: true, folds: true, menu: vec!["Clear history".into()], ..Default::default() });
                    }
                    // The answer's status at the line's end, coloured as the response pane colours it.
                    let (badge, badge_tone) = match s.status {
                        Some(code) if s.request.kind == Kind::Grpc => (grpc::code(code.into()).into(), Some(if code == 0 { Status::Ok } else { Status::Error })),
                        Some(code) => (code.to_string(), Some(match code {
                            200..=299 => Status::Ok,
                            300..=399 => Status::Neutral,
                            400..=499 => Status::Warning,
                            _ => Status::Error,
                        })),
                        None => ("Failed".into(), Some(Status::Error)),
                    };
                    let leaf = TreeItem { id: i.to_string(), label, tag: tag.into(), tone, tag_color: (s.request.kind == Kind::Http).then(|| method_color(&s.request.method)), menu: menu.clone(), badge, badge_tone, ..Default::default() };
                    groups.last_mut().expect("pushed above").children.push(leaf);
                }
                if self.history.is_empty() {
                    side.push(Node::text("Sent requests show here.", TextStyle::Muted));
                } else if groups.is_empty() {
                    side.push(Node::text("Nothing sent matches.", TextStyle::Muted));
                } else {
                    iconed(&mut groups);
                    side.push(Node::Tree { id: "history".into(), items: groups, selected: None, fold: None });
                }
            }
            side.push(rule());
            // Cmd+F over the sidebar goes to its filter; over the response, to the body's find bar.
            // The search stays at the top; the rest scrolls under it.
            let head = side.remove(0);
            let list = Node::Scroll { id: "side-list".into(), style: Style { grow: true, full_width: true, ..Style::default() }, children: side, lazy: false };
            let mut side = vec![keyed(bx(Style { full_width: true, full_height: true, ..Style::default() }, vec![head, list], None, ""), "secondary-f", "find-focus")];
            let mut main = Vec::new();
            if let Some((text, error)) = &self.notice {
                main.push(Node::text(text.clone(), if *error { TextStyle::Error } else { TextStyle::Muted }));
            }
            if !self.tabs.is_empty() {
                let tabs = self
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, (o, _))| self.tab_of(i.to_string(), *o, self.tab_label(*o)))
                    .collect();
                let closed = self.closed.iter().enumerate().map(|(i, (o, label))| self.tab_of(i.to_string(), *o, label.clone())).collect();
                let dirty = self.tabs.iter().enumerate().filter(|(_, (o, _))| self.marked(*o)).map(|(i, _)| i.to_string()).collect();
                let menu = ["Close", "Close others", "Close to the right", "Close all", "Force close", "Force close all"].map(String::from).to_vec();
                let tabs = Node::Tabs { id: "open".into(), tabs, selected: self.active.map(|i| i.to_string()), closable: true, add: Some("New HTTP request".into()), menu, find: true, closed, dirty };
                // The environment at the tabs' right, as in Postman: it holds for every request.
                let env = (!self.environments.is_empty()).then(|| {
                    let options = std::iter::once(NO_ENV.to_owned()).chain(self.environments.iter().map(|e| e.name.clone())).collect();
                    let selected = if self.env().is_none() { NO_ENV.to_owned() } else { self.environment.clone() };
                    Node::row(vec![Node::Select { id: "environment".into(), label: String::new(), options, selected: Some(selected), colors: vec![], search: true, note: String::new(), actions: vec![] }])
                });
                main.push(bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 12., full_width: true, ..Style::default() }, std::iter::once(bx(Style { grow: true, ..Style::default() }, vec![tabs], None, "")).chain(env).collect(), None, ""));
            }
            // The request open, for its code snippet.
            let mut coded = None;
            match self.current() {
                Some(Open::Settings(ci)) if ci < self.collections.len() => self.settings_page(&mut main, &self.collections[ci].1),
                Some(Open::Example(ci, ri, ei)) if self.example(ci, ri, ei).is_some() => self.example_page(&mut main, ci, ri, ei),
                Some(Open::Folder(ci, fi)) if self.collections.get(ci).is_some_and(|(_, c)| fi < c.folders.len()) => {
                    let f = &self.collections[ci].1.folders[fi];
                    main.push(Node::text("Runs on every request in this folder, after the collection's script and before the request's own.", TextStyle::Muted));
                    script_editor(&mut main, self.script_phase, "folder-", &f.pre_script, &f.post_script);
                }
                Some(Open::Runner) if self.run.is_some() => {
                    if let Some(run) = &self.run {
                        self.runner_page(&mut main, run);
                    }
                }
                Some(Open::Environment(i)) if i < self.environments.len() => {
                    let e = &self.environments[i];
                    main.push(live("env", vec![field("name", "Name", &e.name)]));
                    main.push(Node::text("Pick it at the right of the tabs: its variables go over the collection's.", TextStyle::Muted));
                    main.push(variable_pairs("env-vars", &e.variables));
                    main.push(Node::row(vec![Node::Button { id: "env-drop-ask".into(), label: "Delete environment".into(), primary: false }]));
                }
                Some(open) if self.request(open).is_some() => {
                    let (c, r) = self.request(open).unwrap_or_else(|| unreachable!());
                    let answer = self.active.and_then(|i| self.tabs[i].1.as_ref());
                    self.request_page(&mut main, c, r, answer);
                    coded = Some((c, r));
                }
                _ => main.push(start_page(crate::mac_home(&self.home), self.hide_side, self.collections.is_empty())),
            }
            // A run goes on whichever tab is open: each request asks for the next once drawn.
            if self.run.as_ref().is_some_and(|r| r.running && r.going.is_none()) {
                main.push(Node::Steps { steps: Vec::new(), next: Some("run-next".into()) });
            }
            // Open connections, and requests going out, are read again as soon as the page is drawn.
            if self.live.iter().any(|(_, l)| l.id.is_some()) || !self.sending.is_empty() {
                main.push(Node::Steps { steps: Vec::new(), next: Some("stream-poll".into()) });
            }
            // The code snippet in a dialog, as Bruno's Generate code.
            if let Some((c, r)) = coded.filter(|(_, r)| self.coding && matches!(r.kind, Kind::Http | Kind::Grpc)) {
                main.push(Node::Dialog { id: "code-dialog".into(), title: "Generate code".into(), children: self.code_dialog(c, r), width: Some(880.) });
            }
            if let Some(ci) = self.dropping {
                let name = self.collections.get(ci).map_or("", |(_, c)| c.name.as_str());
                let (verb, text) = if self.in_home(ci) {
                    ("Delete", "Its requests and variables are removed from Portix. Export it first to keep a copy.".into())
                } else {
                    ("Remove", format!("It leaves Portix's list; its folder {} and the files in it stay as they are.", self.collections.get(ci).map_or("", |(d, _)| folder_name(d))))
                };
                main.push(Node::Confirm {
                    id: "drop".into(),
                    title: format!("{verb} {name}?"),
                    text,
                    confirm: verb.into(),
                });
            }
            // Scripts from elsewhere run on every Send, with the environment's variables at hand.
            if let Some(c) = self.vetting.and_then(|ci| self.collections.get(ci)).map(|(_, c)| c) {
                let [own, folders, requests] = c.script_places();
                let places: Vec<String> = [(own, "on the collection", "on the collection"), (folders, "on a folder", "on folders"), (requests, "on a request", "on requests")]
                    .into_iter()
                    .filter(|(n, ..)| *n > 0)
                    .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
                    .collect();
                let places = match places.split_last() {
                    Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
                    _ => places.concat(),
                };
                let n = own + folders + requests;
                main.push(Node::Confirm {
                    id: "vet".into(),
                    title: format!("Remove the scripts from {}?", c.name),
                    text: format!(
                        "It came with {n} script{}: {places}. They run on every Send, can read the environment's variables, tokens included, and can send them anywhere. Remove them unless you trust where it came from; the requests stay.",
                        if n == 1 { "" } else { "s" }
                    ),
                    confirm: "Remove scripts".into(),
                });
            }
            if let Some((dir, c)) = self.trusting.and_then(|ci| self.collections.get(ci)) {
                main.push(Node::Confirm {
                    id: "trust".into(),
                    title: format!("Run the scripts of {}?", c.name),
                    text: format!(
                        "Scripts came into its folder, {dir}, from outside Portix, such as by a git pull, or changed there. They run on every Send, can read the environment's variables, tokens included, and can send them anywhere. Trust them only if you know who wrote them; until then, requests that run them are not sent."
                    ),
                    confirm: "Trust scripts".into(),
                });
            }
            if let Some(e) = self.dropping_env.and_then(|i| self.environments.get(i)) {
                main.push(Node::Confirm { id: "env-drop".into(), title: format!("Delete {}?", e.name), text: "Its variables are removed from Portix.".into(), confirm: "Delete".into() });
            }
            if let Some((c, r)) = self.dropping_request.and_then(|(ci, ri)| self.request(Open::Request(ci, ri))) {
                main.push(Node::Confirm {
                    id: "drop-request".into(),
                    title: format!("Delete {}?", r.name),
                    text: format!("It is removed from {}. Export the collection first to keep a copy.", c.name),
                    confirm: "Delete".into(),
                });
            }
            // Keys as in Postman: Cmd+Enter sends, Cmd+S saves (asking where, for a draft), Cmd+T opens a new request.
            let request = self.current().is_some_and(|o| self.request(o).is_some());
            // Cmd+B hides and shows the sidebar, as in VS Code.
            let keys: Vec<Key> = [("", "enter", "send", request), ("", "s", "save-ask", request), ("", "t", "open-add", true), ("alt", "n", "new-collection", true), ("", "b", "sidebar-toggle", true)]
                .into_iter()
                .filter(|(.., on)| *on && self.saving.is_none() && self.closing.is_empty())
                .flat_map(|(with, k, event, _)| shortcut(with, k).into_iter().map(|keys| Key { keys, event: event.into() }))
                .collect();
            if !keys.is_empty() {
                main = vec![Node::Box { style: Style { grow: true, full_width: true, gap: 12., ..Style::default() }, children: main, click: None, value: String::new(), copy: None, tip: None, keys, pick: None }];
            }
            if let Some(saving) = &self.saving {
                main.push(self.save_dialog(saving));
            } else if let Some((_, r)) = self.closing.first().and_then(|o| self.request(*o)) {
                let more = self.closing.len() - 1;
                let text = if more == 0 { "Your changes are lost if you don't save them.".to_owned() } else { format!("Your changes are lost if you don't save them. {more} more tab{} with changes {} next.", if more == 1 { "" } else { "s" }, if more == 1 { "comes" } else { "come" }) };
                let body = vec![
                    Node::Label { text, style: Style { text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] },
                    bx(Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Between), ..Style::default() }, vec![
                        dialog_button("closing-discard", "Don't save", false, true),
                        bx(Style { direction: Direction::Row, gap: 8., ..Style::default() }, vec![dialog_button("closing-cancel", "Cancel", false, true), dialog_button("closing-save", "Save", true, true)], None, ""),
                    ], None, ""),
                ];
                main.push(overlay(dialog_card(&format!("Save changes to {}?", r.name), "closing-cancel", body), "closing-cancel"));
            }
            if let Some((_, c)) = self.sharing.and_then(|ci| self.collections.get(ci)) {
                main.push(share_dialog(c, self.share_format));
            }
            // A menu open: a click anywhere else, sidebar or page, only shuts it, as a menu does.
            if self.adding || self.picking_lang || self.picking_status {
                main.push(click_away());
                side.push(click_away());
            }
            // Its line is dragged to size the sidebar, or to shut and open it;
            // shut, a button by the line, where the hide button was, opens it.
            Node::Split { side: if self.hide_side { vec![] } else { side }, main, toggle: Some("sidebar".into()), icon: None }
        }

        /// Postman's Save request: a name, then the collection or folder to put it in.
        fn save_dialog(&self, saving: &Saving) -> Node {
            let filter = saving.filter.to_lowercase();
            let mut rows = Vec::new();
            for (ci, (_, c)) in self.collections.iter().enumerate() {
                let mut folders: Vec<&[String]> = c.requests.iter().flat_map(|r| (1..=r.folder.len()).map(|n| &r.folder[..n])).collect();
                folders.sort_by_key(|f| f.iter().map(|n| model::natural(n)).collect::<Vec<_>>());
                folders.dedup();
                let lines = std::iter::once((Vec::new(), c.name.clone())).chain(folders.into_iter().map(|f| (f.to_vec(), f.last().cloned().unwrap_or_default())));
                for (path, label) in lines {
                    if !filter.is_empty() && !label.to_lowercase().contains(&filter) {
                        continue;
                    }
                    let on = saving.at.as_ref() == Some(&(ci, path.clone()));
                    let id = if path.is_empty() { format!("c{ci}") } else { format!("{ci}/f/{}", path.join("/")) };
                    rows.push(bx(
                        Style { direction: Direction::Row, align: Some(Place::Center), height: Some(30.), padding_x: 10. + 16. * path.len() as f32, radius: 4., text_size: Some(TextSize::Sm), bold: path.is_empty(), text_color: Some(if on || path.is_empty() { Token::Text } else { Token::Muted }), background: on.then_some(Token::Selected), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() },
                        vec![label_node(&label)],
                        Some("save-at"),
                        &id,
                    ));
                }
            }
            if rows.is_empty() {
                rows.push(bx(Style { padding_x: 10., padding_y: 8., text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() }, vec![label_node(if self.collections.is_empty() { "No collections yet. Make one below." } else { "No collection or folder has that name." })], None, ""));
            }
            let place = match &saving.at {
                Some((ci, path)) => std::iter::once(self.collections[*ci].1.name.clone()).chain(path.iter().cloned()).collect::<Vec<_>>().join(" / "),
                None => "Select a collection".into(),
            };
            let muted = |t: &str| Node::Label { text: t.into(), style: Style { text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] };
            let strong = |t: &str| Node::Label { text: t.into(), style: Style { text_size: Some(TextSize::Sm), bold: true, ..Style::default() }, marks: vec![] };
            let ready = saving.at.is_some() && !saving.name.trim().is_empty();
            let card = bx(
                Style { width: Some(520.), gap: 14., padding_x: 20., padding_y: 18., radius: 10., background: Some(Token::SurfaceCard), border: Some(Token::Border), ..Style::default() },
                vec![
                    bx(Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Between), ..Style::default() }, vec![
                        Node::Label { text: "Save request".into(), style: Style { text_size: Some(TextSize::Base), bold: true, ..Style::default() }, marks: vec![] },
                        bx(Style { padding_x: 4., padding_y: 4., radius: 4., hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() }, vec![Node::Icon { name: "close".into(), color: Some(Token::Muted), size: Some(16.) }], Some("save-cancel"), ""),
                    ], None, ""),
                    bx(Style { gap: 6., ..Style::default() }, vec![
                        strong("Request name"),
                        Node::Input { id: "save-name".into(), value: saving.name.clone(), placeholder: String::new(), style: Style { full_width: true, ..Style::default() }, change: Some("save-name".into()), submit: ready.then(|| "save-do".into()), multiline: false, bare: false },
                    ], None, ""),
                    bx(Style { gap: 6., ..Style::default() }, vec![
                        bx(Style { direction: Direction::Row, gap: 6., ..Style::default() }, vec![strong("Save to"), muted(&place)], None, ""),
                        bx(Style { border: Some(Token::Border), radius: 6., ..Style::default() }, vec![
                            bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., padding_x: 10., padding_y: 6., ..Style::default() }, vec![
                                Node::Icon { name: "search".into(), color: Some(Token::Muted), size: Some(16.) },
                                Node::Input { id: "save-filter".into(), value: saving.filter.clone(), placeholder: "Search for collection or folder".into(), style: Style { grow: true, ..Style::default() }, change: Some("save-filter".into()), submit: None, multiline: false, bare: false },
                            ], None, ""),
                            Node::Scroll { id: "save-places".into(), style: Style { max_height: Some(260.), padding_x: 4., padding_y: 4., ..Style::default() }, children: rows, lazy: false },
                        ], None, ""),
                    ], None, ""),
                    bx(Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Between), ..Style::default() }, vec![
                        bx(Style { padding_x: 6., padding_y: 6., radius: 6., text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() }, vec![label_node("New collection")], Some("save-new-collection"), ""),
                        bx(Style { direction: Direction::Row, gap: 8., ..Style::default() }, vec![dialog_button("save-do", "Save", true, ready), dialog_button("save-cancel", "Cancel", false, true)], None, ""),
                    ], None, ""),
                ],
                None,
                "",
            );
            overlay(card, "save-cancel")
        }

        fn request_page(&self, main: &mut Vec<Node>, c: &Collection, r: &Request, answer: Option<&Result<Answer, String>>) {
            // `{{name}}` in the fields below shows in colour, its value on hover.
            // A secret's value is not shown where the pointer happens to rest.
            let shown = |vars: &[Kv]| vars.iter().map(|v| Pair { key: v.key.clone(), value: if v.secret { "\u{2022}".repeat(8) } else { v.value.clone() }, on: v.on, secret: None }).collect();
            main.push(Node::Variables { values: shown(&c.variables), scope: "Collection".into(), change: Some("variable".into()) });
            if let Some(e) = self.env() {
                main.push(Node::Variables { values: shown(&e.variables), scope: e.name.clone(), change: Some("variable".into()) });
            }
            // `{{$guid}}` and the like: what each gives, under its own badge.
            let generated = model::DYNAMIC.iter().map(|(k, v)| Pair { key: (*k).into(), value: format!("{v}, new on each send"), on: true, secret: None }).collect();
            main.push(Node::Variables { values: generated, scope: "Generated".into(), change: None });
            // The address bar: method, url, Send. The tab names the request; Rename edits it.
            // Each kind's tag in its own colour, as its icon has, as HTTP's methods have theirs.
            let tag = |t: &str| Node::Label { text: t.into(), style: Style { mono: true, text_color: kind_icon(r.kind).map(|(_, c)| c), ..Style::default() }, marks: vec![] };
            let method = match r.kind {
                Kind::Graphql => tag("GQL"),
                Kind::Websocket => tag("WS"),
                Kind::Sse => tag("SSE"),
                Kind::Grpc => tag("gRPC"),
                Kind::SocketIo => tag("SIO"),
                Kind::Mqtt => tag("MQTT"),
                Kind::Amqp => tag("AMQP"),
                Kind::Kafka => tag("KAFKA"),
                Kind::Http => Node::Select { id: "method".into(), label: String::new(), options: model::METHODS.map(String::from).to_vec(), selected: Some(r.method.clone()), colors: model::METHODS.map(method_color).to_vec(), search: false, note: String::new(), actions: vec![] },
            };
            let conn = self.current().and_then(|o| self.live.iter().find(|(l, _)| *l == o)).map(|(_, l)| l);
            let connected = conn.is_some_and(|l| l.id.is_some());
            // Cancel while the handshake goes, as Send's does while a request goes.
            let connected_label = if conn.is_some_and(|l| l.id.is_some() && !l.ready) { "Cancel" } else { "Disconnect" };
            let (placeholder, submit) = match r.kind {
                Kind::Websocket => ("wss://echo.example.com", if connected { connected_label } else { "Connect" }),
                Kind::Sse => ("https://api.example.com/events", if connected { connected_label } else { "Connect" }),
                Kind::SocketIo => ("http://localhost:3000", if connected { connected_label } else { "Connect" }),
                Kind::Mqtt => ("mqtt://localhost:1883", if connected { connected_label } else { "Connect" }),
                Kind::Amqp => ("amqp://localhost:5672", if connected { connected_label } else { "Connect" }),
                Kind::Kafka => ("kafka://localhost:9092", if connected { connected_label } else { "Connect" }),
                Kind::Grpc => ("grpc://localhost:50051", "Send"),
                // While it goes, a plain Cancel stands where Send was, as Postman's does.
                _ if self.current().is_some_and(|o| self.sending.iter().any(|(s, ..)| *s == o)) => ("https://api.example.com/users", "Cancel"),
                _ => ("https://api.example.com/users", "Send"),
            };
            // gRPC's method, from the schema, picked where HTTP's method is; the
            // list ends with where to load the methods from.
            let pool = (r.kind == Kind::Grpc).then(|| self.pools.get(&pool_key(r))).flatten();
            let rpc_pick = (r.kind == Kind::Grpc).then(|| {
                let mut options = match pool {
                    Some(Ok(p)) => grpc::methods(p),
                    _ => Vec::new(),
                };
                if !r.rpc.is_empty() && !options.contains(&r.rpc) {
                    options.insert(0, r.rpc.clone());
                }
                let actions = vec![
                    SelectAction { id: "proto-file".into(), label: "Import .proto file".into(), hint: "Read the methods from a file on this computer.".into(), file: true },
                    SelectAction { id: "grpc-reflect".into(), label: "Use server reflection".into(), hint: "Ask the server at the address for its methods.".into(), file: false },
                ];
                let note = "Load the services and methods from a .proto file or the server.".into();
                Node::Select { id: "rpc".into(), label: String::new(), search: !options.is_empty(), options, selected: (!r.rpc.is_empty()).then(|| r.rpc.clone()), colors: vec![], note, actions }
            });
            main.push(Node::row(std::iter::once(method).chain(rpc_pick).chain([
                Node::Form {
                    id: "send".into(),
                    fields: vec![Field { placeholder: placeholder.into(), ..field("url", "", &r.url) }],
                    submit: submit.into(),
                    inline: true,
                    change: Some("url".into()),
                },
            ])
            // As Postman's; the tab's dot says when there is something to save.
            .chain(std::iter::once(framed("save", "save-ask", "Save", false)))
            .chain(matches!(r.kind, Kind::Http | Kind::Grpc).then(|| framed("code", "code-open", "Generate code", self.coding)))
            .collect()));
            if let Some(Err(e)) = pool {
                main.push(Node::text(e.clone(), TextStyle::Error));
            }
            let count = |label: &str, n: usize| if n == 0 { label.to_owned() } else { format!("{label} ({n})") };
            let params = r.params();
            let tab = if request_tabs(r.kind).contains(&self.tab) { self.tab } else { request_tabs(r.kind)[0] };
            let tabs = request_tabs(r.kind)
                .iter()
                .map(|&id| Tab {
                    id: id.into(),
                    label: match id {
                        "params" => count("Params", params.iter().filter(|p| p.on).count()),
                        "body" => "Body".into(),
                        "headers" if r.kind == Kind::Grpc => count("Metadata", r.headers.iter().filter(|h| h.on).count()),
                        "definition" => "Definition".into(),
                        "headers" => count("Headers", r.headers.iter().filter(|h| h.on).count()),
                        "auth" => "Auth".into(),
                        "will" if !r.mqtt.will_topic.trim().is_empty() => "Last Will \u{2022}".into(),
                        "will" => "Last Will".into(),
                        "settings" if r.kind == Kind::Mqtt && (!r.mqtt.client_id.is_empty() || r.mqtt.keep_alive.is_some() || r.mqtt.keep_session) => "Settings \u{2022}".into(),
                        "settings" if r.kind == Kind::Mqtt => "Settings".into(),
                        "settings" if !r.settings.plain() => "Settings \u{2022}".into(),
                        "settings" => "Settings".into(),
                        "scripts" if !r.pre_script.trim().is_empty() || !r.post_script.trim().is_empty() => "Scripts \u{2022}".into(),
                        "scripts" => "Scripts".into(),
                        "query" => "Query".into(),
                        "schema" => "Schema".into(),
                        "message" => "Message".into(),
                        _ => "Variables".into(),
                    },
                    ..Tab::default()
                })
                .collect();
            let mut left = vec![Node::Tabs { id: "tab".into(), tabs, selected: Some(tab.into()), closable: false, add: None, menu: vec![], find: false, closed: vec![], dirty: vec![] }];
            // A message that reads as JSON gets Beautify, as a JSON body does.
            let beautify = (r.kind != Kind::Http && r.body.trim_start().starts_with(['{', '['])).then(|| link("Beautify", "beautify"));
            match tab {
                "auth" => {
                    // MQTT and AMQP log in with a user name and password only.
                    let broker = matches!(r.kind, Kind::Mqtt | Kind::Amqp | Kind::Kafka);
                    let options = if broker { [0, 1, 3].map(|i| model::AUTHS[i].to_owned()).to_vec() } else { model::AUTHS.map(String::from).to_vec() };
                    if broker {
                        left.push(quiet(match r.kind {
                            Kind::Amqp => "The broker gets Basic auth's user name and password when connecting; without them, guest.",
                            Kind::Kafka => "The broker gets Basic auth's user name and password by SASL PLAIN when connecting; without them, no login.",
                            _ => "The broker gets Basic auth's user name and password when connecting.",
                        }));
                    }
                    left.push(Node::row(vec![Node::Select { id: "auth".into(), label: "Type".into(), options, selected: Some(r.auth.label().into()), colors: vec![], search: false, note: String::new(), actions: vec![] }]));
                    match &r.auth {
                        Auth::Inherit => left.push(Node::text(format!("Uses the auth of {}: {}.", c.name, c.auth.label().to_lowercase()), TextStyle::Muted)),
                        a => auth_fields(&mut left, "auth-edit", a),
                    }
                }
                "headers" => {
                    if r.kind == Kind::Kafka {
                        left.push(quiet("Sent as each produced record's headers."));
                    }
                    left.push(pairs("headers", &r.headers, "Key"));
                }
                "body" => {
                    // As Postman picks it: a radio per kind, side by side.
                    let options = BODY_CHOICES.map(String::from).to_vec();
                    let raw = r.body_mode.raw();
                    let selected = match r.body_mode {
                        BodyMode::None => "none",
                        BodyMode::Multipart => "form-data",
                        BodyMode::Form => "x-www-form-urlencoded",
                        BodyMode::File => "binary",
                        _ => "raw",
                    };
                    // In a column that may narrow, so the choices go onto a second line rather than off the edge.
                    let mut line = vec![bx(Style { grow: true, min_width: Some(0.), ..Style::default() }, vec![Node::Choice { id: "body-mode".into(), options, selected: Some(selected.into()) }], None, "")];
                    if let Some(raw) = raw {
                        // The menu hangs below the language, over the body.
                        let mut children = vec![lang_picker(raw.1)];
                        children.extend(self.picking_lang.then(|| lang_menu(raw.1)));
                        line.push(bx(Style::default(), children, None, ""));
                    }
                    let beautify = (r.body_mode == BodyMode::Json).then(|| link("Beautify", "beautify"));
                    left.push(bx(Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Between), full_width: true, wrap: true, ..Style::default() }, std::iter::once(bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 12., grow: true, min_width: Some(0.), ..Style::default() }, line, None, "")).chain(beautify).collect(), None, ""));
                    match r.body_mode {
                        BodyMode::None => left.push(Node::text("This request has no body.", TextStyle::Muted)),
                        BodyMode::Form => left.push(pairs("form", &r.form, "Key")),
                        BodyMode::Multipart => {
                            left.push(pairs("form-data", &r.form_data, "Key"));
                            left.extend(file_rows(&r.files));
                        }
                        BodyMode::File => left.extend(binary_rows(&r.file)),
                        _ => left.push(live("body", vec![Field { multiline: true, wrap: true, code: true, fill: true, ..field("body", "", &r.body) }])),
                    }
                }
                "settings" if r.kind == Kind::Mqtt => left.extend(mqtt_settings_rows(&r.mqtt)),
                "settings" => left.extend(settings_rows(&r.settings, r.kind == Kind::Grpc)),
                "will" => left.extend(will_rows(&r.mqtt)),
                "scripts" => script_editor(&mut left, self.script_phase, "", &r.pre_script, &r.post_script),
                "query" => left.push(live("query", vec![Field { multiline: true, wrap: true, code: true, fill: true, ..field("query", "", &r.query) }])),
                "variables" => left.push(live("variables", vec![Field { multiline: true, wrap: true, code: true, fill: true, ..field("variables", "Variables, as JSON", &r.variables) }])),
                "schema" => self.schema_rows(&mut left, &r.url),
                "message" if r.kind == Kind::Grpc => {
                    left.push(live("ws-message", vec![Field { multiline: true, wrap: true, code: true, fill: true, ..field("body", "", &r.body) }]));
                    // The method's fields, filled with examples, next to Beautify.
                    let example = matches!(pool, Some(Ok(_)) if !r.rpc.is_empty()).then(|| link("Example message", "grpc-example"));
                    let tools: Vec<Node> = beautify.into_iter().chain(example).collect();
                    if !tools.is_empty() {
                        left.push(Node::row(tools));
                    }
                    if let Some(Ok(p)) = pool.filter(|_| !r.rpc.is_empty()) {
                        if grpc::method(p, &r.rpc).is_ok_and(|m| m.is_client_streaming()) {
                            left.push(quiet("This method takes a stream: a JSON array sends each item as a message, in turn."));
                        }
                    }
                }
                "definition" => {
                    match &r.proto {
                        None => left.push(quiet("The methods come from the server's reflection, asked with this request's metadata and auth. To use a .proto file instead, import one from the method list.")),
                        Some(text) => {
                            left.push(quiet("One file. It may import Google's well-known types (google/protobuf/...); paste anything else it imports into it."));
                            left.push(live("proto", vec![Field { multiline: true, wrap: true, code: true, fill: true, ..field("proto", "", text) }]));
                        }
                    }
                }
                "message" if r.kind == Kind::Mqtt => {
                    let subscribe = Field { multiline: true, placeholder: "sensors/#".into(), ..field("subscribe", "Subscribe to, one topic a line", &r.subscribe) };
                    left.push(live("ws-message", vec![subscribe]));
                    left.push(Node::row(vec![Node::Button { id: "mqtt-subscribe".into(), label: "Subscribe".into(), primary: false }, quiet(if connected { "Subscribes now, as well as on connecting." } else { "Subscribed to on connecting." })]));
                    let fields = vec![Field { placeholder: "sensors/kitchen".into(), ..field("event", "Topic", &r.event) }, Field { multiline: true, wrap: true, code: true, fill: true, ..field("body", "Message, as text or JSON", &r.body) }];
                    left.push(live("broker-message", fields));
                    let retain = Node::Choice { id: "mqtt-retain".into(), options: vec!["Not retained".into(), "Retained".into()], selected: Some(if r.retain { "Retained" } else { "Not retained" }.into()) };
                    left.push(Node::row(vec![qos_choice("mqtt-qos", r.qos), retain]));
                    left.push(Node::row(std::iter::once(Node::Button { id: "ws-send".into(), label: "Publish".into(), primary: connected }).chain(beautify).collect()));
                }
                "message" if r.kind == Kind::Amqp => {
                    let queues = Field { multiline: true, placeholder: "orders".into(), ..field("subscribe", "Consume from, one queue a line", &r.subscribe) };
                    left.push(live("ws-message", vec![queues]));
                    left.push(Node::row(vec![Node::Button { id: "amqp-consume".into(), label: "Consume".into(), primary: false }, quiet(if connected { "Consumes now, as well as on connecting." } else { "Consumed from on connecting." })]));
                    let fields = vec![
                        Field { placeholder: "Empty: the default exchange".into(), ..field("exchange", "Exchange", &r.exchange) },
                        Field { placeholder: "A queue's name, for the default exchange".into(), ..field("event", "Routing key", &r.event) },
                        Field { multiline: true, wrap: true, code: true, fill: true, ..field("body", "Message, as text or JSON", &r.body) },
                    ];
                    left.push(live("broker-message", fields));
                    left.push(Node::row(std::iter::once(Node::Button { id: "ws-send".into(), label: "Publish".into(), primary: connected }).chain(beautify).collect()));
                }
                "message" if r.kind == Kind::Kafka => {
                    let topics = Field { multiline: true, placeholder: "orders".into(), ..field("subscribe", "Consume from, one topic a line", &r.subscribe) };
                    left.push(live("ws-message", vec![topics]));
                    let from = Node::Choice { id: "kafka-from".into(), options: vec!["From now on".into(), "From the start".into()], selected: Some(if r.kafka.from_start { "From the start" } else { "From now on" }.into()) };
                    left.push(Node::row(vec![Node::Button { id: "kafka-consume".into(), label: "Consume".into(), primary: false }, from, quiet(if connected { "Consumes now, as well as on connecting." } else { "Consumed from on connecting." })]));
                    let fields = vec![
                        Field { placeholder: "orders".into(), ..field("event", "Topic", &r.event) },
                        Field { placeholder: "user-42".into(), ..field("kafka-key", "Key, empty for none", &r.kafka.key) },
                        Field { placeholder: "0".into(), ..field("kafka-partition", "Partition, empty to pick one", &r.kafka.partition) },
                        Field { multiline: true, wrap: true, code: true, fill: true, ..field("body", "Value, as text or JSON", &r.body) },
                    ];
                    left.push(live("broker-message", fields));
                    let acks = Node::Choice { id: "kafka-acks".into(), options: vec!["Wait for acks".into(), "No acks".into()], selected: Some(if r.kafka.no_acks { "No acks" } else { "Wait for acks" }.into()) };
                    left.push(Node::row(vec![acks]));
                    left.push(Node::row(std::iter::once(Node::Button { id: "ws-send".into(), label: "Produce".into(), primary: connected }).chain(beautify).collect()));
                }
                "message" => {
                    let sio = r.kind == Kind::SocketIo;
                    let mut fields = vec![Field { multiline: true, wrap: true, code: true, fill: true, ..field("body", if sio { "Data, as JSON or text" } else { "" }, &r.body) }];
                    if sio {
                        fields.insert(0, Field { placeholder: "message".into(), ..field("event", "Event", &r.event) });
                    }
                    left.push(live("ws-message", fields));
                    left.push(Node::row(std::iter::once(Node::Button { id: "ws-send".into(), label: if sio { "Emit" } else { "Send message" }.into(), primary: connected }).chain(beautify).collect()));
                }
                _ => left.push(pairs("params", &params, "Key")),
            }
            // A draft's is kept once the draft is saved, as in Postman.
            let savable = matches!(self.current(), Some(Open::Request(..) | Open::Draft(..)));
            let right = if r.kind.streams() {
                stream_pane(r.kind, conn)
            } else {
                let going = self.current().and_then(|o| self.sending.iter().find(|s| s.0 == o)).map(|s| s.4.elapsed());
                match going {
                    Some(so_far) => sending_pane(so_far),
                    // A saved example keeps no time; a request, saved or a draft, shows it.
                    None => self.answer_pane(answer, savable, !matches!(self.current(), Some(Open::Example(..)))),
                }
            };
            main.push(Node::Panes { left, right, below: self.below, movable: Some("response-place".into()) });
        }

        /// Code snippet: the request as it would go out, variables filled in, as code in a language to copy.
        fn code_dialog(&self, c: &Collection, r: &Request) -> Vec<Node> {
            let grpc = r.kind == Kind::Grpc;
            let method = r.method.clone();
            let c = c.resolved(self.env());
            let (langs, lang) = if grpc { (&snippet::GRPC_LANGS[..], snippet::GRPC_LANGS[0]) } else { (&snippet::LANGS[..], self.code_lang.as_str()) };
            let code = match r.wire(&c) {
                Ok(w) if grpc => {
                    // As grpc_call sends it: its content type is gRPC's own, not metadata.
                    let metadata: Vec<(String, String)> = w.headers.into_iter().filter(|(n, _)| !n.eq_ignore_ascii_case("content-type")).collect();
                    let address = grpc::address(&w.url);
                    let m = self.pools.get(&pool_key(r)).and_then(|p| p.as_ref().ok()).and_then(|p| grpc::method(p, &r.rpc).ok());
                    let file = r.proto.as_ref().map(|_| m.as_ref().map_or_else(|| "request.proto".to_owned(), |m| m.parent_file().name().to_owned()));
                    let call = snippet::Call {
                        target: address.split_once("://").map_or(address.as_str(), |(_, t)| t),
                        tls: address.starts_with("https://"),
                        verify: r.settings.verify_tls,
                        rpc: &r.rpc,
                        metadata: &metadata,
                        body: &w.body,
                        proto: file.as_deref(),
                    };
                    snippet::grpc(&call)
                }
                Ok(mut w) => {
                    aws(&r.auth_in(&c), &method, &w.url, &mut w.headers, w.payload.is_none().then_some(w.body.as_str()));
                    snippet::code(lang, &method, &w.url, &w.headers, &w.body, w.payload.as_ref())
                }
                Err(e) => e,
            };
            let done = self.copied.as_deref() == Some("code");
            let copy = Node::Box {
                style: Style { direction: Direction::Row, align: Some(Place::Center), justify: Some(Place::Center), width: Some(28.), height: Some(28.), radius: 4., hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() },
                // A check for a moment after the click, so the copy is seen to have happened.
                children: vec![if done { Node::Icon { name: "check".into(), color: Some(Token::Accent), size: Some(16.) } } else { Node::Icon { name: "copy".into(), color: Some(Token::Muted), size: Some(16.) } }],
                click: Some("copied".into()),
                value: "code".into(),
                copy: Some(code.clone()),
                tip: Some(if done { "Copied".into() } else { "Copy the snippet".into() }),
                keys: vec![],
                pick: None,
            };
            // Each language once down the left, as in Bruno; its libraries are chips over the code.
            let picked = snippet::group(lang);
            let mut groups: Vec<&str> = langs.iter().map(|l| snippet::group(l)).collect();
            groups.dedup();
            let rows = groups
                .iter()
                .map(|g| {
                    let on = *g == picked;
                    // A click picks the language's first library.
                    let first = langs.iter().find(|l| snippet::group(l) == *g).copied().unwrap_or(g);
                    let style = Style { full_width: true, padding_x: 10., padding_y: 6., radius: 4., text_size: Some(TextSize::Sm), background: on.then_some(Token::Selected), text_color: Some(if on { Token::Text } else { Token::Muted }), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() };
                    // The language's logo, as the Files view shows its files.
                    let logo = match *g {
                        "cURL" | "Shell" | "grpcurl" => "console",
                        "HTTP" => "http",
                        "C" => "c",
                        "C#" => "csharp",
                        "Dart" => "dart",
                        "Go" => "go",
                        "Java" => "java",
                        "JavaScript" => "javascript",
                        "Kotlin" => "kotlin",
                        "Node.js" => "nodejs",
                        "Objective-C" => "objective-c",
                        "OCaml" => "ocaml",
                        "PHP" => "php",
                        "PowerShell" => "powershell",
                        "Python" => "python",
                        "R" => "r",
                        "Ruby" => "ruby",
                        "Swift" => "swift",
                        _ => "rust",
                    };
                    let mark = Node::Icon { name: format!("file:{logo}"), color: None, size: Some(16.) };
                    bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., ..style }, vec![mark, label_node(g)], Some("code-lang"), first)
                })
                .collect();
            let list = Node::Scroll { id: "code-langs".into(), style: Style { width: Some(190.), max_height: Some(480.), gap: 2., ..Style::default() }, children: rows, lazy: false };
            let variants: Vec<Node> = langs
                .iter()
                .filter(|l| snippet::group(l) == picked && l.contains(" - "))
                .map(|l| {
                    let on = *l == lang;
                    let style = Style { padding_x: 10., padding_y: 3., radius: 12., text_size: Some(TextSize::Xs), border: Some(if on { Token::Accent } else { Token::Border }), background: on.then_some(Token::Selected), text_color: Some(if on { Token::Text } else { Token::Muted }), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() };
                    bx(style, vec![label_node(snippet::variant(l))], Some("code-lang"), l)
                })
                .collect();
            // In the code box the scripts use, line numbers and all; with no event, nothing typed is kept.
            let shown = Node::Form { id: "code-view".into(), fields: vec![Field { multiline: true, wrap: true, code: true, rows: 22, ..field("code", "", &code) }], submit: String::new(), inline: false, change: None };
            let said = if done { "Copied to the clipboard." } else { "Variables are filled in from the collection and the environment in use, tokens included." };
            let note = Node::Label { text: said.into(), style: Style { grow: true, text_size: Some(TextSize::Xs), text_color: Some(if done { Token::Accent } else { Token::Muted }), ..Style::default() }, marks: vec![] };
            let head = bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., full_width: true, ..Style::default() }, vec![note, copy], None, "");
            let chips = (variants.len() > 1).then(|| bx(Style { direction: Direction::Row, align: Some(Place::Center), gap: 6., wrap: true, full_width: true, ..Style::default() }, variants, None, ""));
            let code = bx(Style { grow: true, gap: 8., min_width: Some(0.), ..Style::default() }, std::iter::once(head).chain(chips).chain(std::iter::once(shown)).collect(), None, "");
            vec![bx(Style { direction: Direction::Row, gap: 16., full_width: true, ..Style::default() }, vec![list, code], None, "")]
        }

        /// The answer beside the request, as in Bruno.
        fn answer_pane(&self, answer: Option<&Result<Answer, String>>, savable: bool, timed: bool) -> Vec<Node> {
            let status = match answer {
                // The status in a pill coloured by its class, the time and size quieter beside it.
                Some(Ok(a)) => {
                    let tone = match a.grpc {
                        Some(0) => Token::Accent,
                        Some(_) => Token::Danger,
                        None => tone(a.status),
                    };
                    let said = match a.grpc {
                        Some(code) => format!("{code} {}", grpc::code(code)),
                        None => format!("{} {}", a.status, model::reason(a.status)),
                    };
                    let quiet = Style { text_size: Some(TextSize::Xs), text_color: Some(Token::Muted), ..Style::default() };
                    vec![
                        bx(badge(tone), vec![label_node(&said)], None, ""),
                        // A saved example keeps no time.
                        Node::Label { text: if timed { format!("{}{} \u{b7} {}", if a.version.is_empty() { String::new() } else { format!("{} \u{b7} ", a.version) }, a.took(), model::size(a.raw.len().max(a.body.len() * usize::from(a.raw.is_empty())))) } else { model::size(a.body.len()) }, style: quiet, marks: vec![] },
                    ]
                }
                // A message on its own line, where it can wrap.
                Some(Err(e)) if e == "Cancelled." => return vec![head(vec![], vec![]), middle(vec![Node::Label { text: "Request cancelled".into(), style: Style { text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), ..Style::default() }, marks: vec![] }])],
                Some(Err(e)) => return vec![head(vec![], vec![]), failed(e)],
                // In a box that may narrow, so the line wraps in a narrow pane.
                None => vec![bx(Style { grow: true, min_width: Some(0.), ..Style::default() }, vec![Node::text("Press Send to see the response here.", TextStyle::Muted)], None, "")],
            };
            // A response that came back can be kept with its request, as Postman's Save as example does.
            let save = (savable && matches!(answer, Some(Ok(a)) if a.grpc.is_none())).then(|| icon_button("save-example", "save", "Save as example in the collection", None));
            // The body to a file of the user's: text as it is, other bytes as they came.
            let mut right = vec![head(status, save.into_iter().collect())];
            let Some(Ok(a)) = answer else { return right };
            let kind = content_type(a);
            let page = kind.contains("html");
            let picture = kind.starts_with("image/");
            let mut tabs = vec![Tab { id: "body".into(), label: "Body".into(), ..Tab::default() }];
            if page || picture {
                tabs.push(Tab { id: "preview".into(), label: "Preview".into(), ..Tab::default() });
            }
            tabs.push(Tab { id: "headers".into(), label: format!("Headers ({})", a.headers.len()), ..Tab::default() });
            let scripted = !a.tests.is_empty();
            if scripted {
                let passed = a.tests.iter().filter(|t| t.passed).count();
                tabs.push(Tab { id: "tests".into(), label: format!("Tests ({passed}/{})", a.tests.len()), ..Tab::default() });
            }
            // The jar's cookies for the site the answer came from.
            let site = cookies::parts(&a.url).filter(|_| a.grpc.is_none()).map(|_| cookies::for_host(&self.jar, &a.url));
            if let Some(kept) = &site {
                tabs.push(Tab { id: "cookies".into(), label: format!("Cookies ({})", kept.len()), ..Tab::default() });
            }
            let at = match self.answer_tab {
                "tests" if !scripted => "body",
                "preview" if !(page || picture) => "body",
                "cookies" if site.is_none() => "body",
                t => t,
            };
            if let (Some(kept), "cookies") = (&site, at) {
                right.push(Node::Tabs { id: "answer".into(), tabs, selected: Some(at.into()), closable: false, add: None, menu: vec![], find: false, closed: vec![], dirty: vec![] });
                right.extend(self.cookie_rows(kept, &a.url));
                return right;
            }
            right.push(Node::Tabs { id: "answer".into(), tabs, selected: Some(at.into()), closable: false, add: None, menu: vec![], find: false, closed: vec![], dirty: vec![] });
            if at == "tests" {
                for t in &a.tests {
                    right.push(if t.passed { Node::text(format!("\u{2713} {}", t.name), TextStyle::Body) } else { Node::text(format!("\u{00D7} {}: {}", t.name, t.message), TextStyle::Error) });
                }
                return right;
            }
            if at == "preview" {
                let bytes = if a.raw.is_empty() { a.body.as_bytes() } else { &a.raw };
                if picture && bytes.len() > PASSED {
                    right.push(Node::text(format!("The image is larger than {} to show here.", model::size(PASSED)), TextStyle::Muted));
                } else if picture {
                    right.push(Node::Image { data: model::base64(bytes), height: Some(480.) });
                } else {
                    let page = with_base(&a.body, &a.url);
                    right.push(Node::Open { label: "Open in browser".into(), name: "response.html".into(), content: page.clone() });
                    right.push(Node::Web { html: page, base: None, height: None });
                }
                return right;
            }
            if at == "headers" {
                let rows = a.headers.iter().enumerate().map(|(i, (n, v))| Row { id: i.to_string(), cells: vec![n.clone(), v.clone()], status: None }).collect();
                right.push(Node::Table { id: "answer-headers".into(), columns: vec!["Header".into(), "Value".into()], rows, selected: None, search: None, checked: None, copy: true });
                return right;
            }
            if !a.raw.is_empty() {
                let more = if page || picture { " See Preview." } else { "" };
                right.push(Node::text(format!("{} of {}, not text.{more}", model::size(a.raw.len()), if kind.is_empty() { "data" } else { kind.as_str() }), TextStyle::Muted));
                return right;
            }
            if a.body.is_empty() {
                // A redirect, a 204 or a HEAD: say so rather than draw an empty box.
                let location = a.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("location")).map(|(_, v)| format!(" It points to {v}."));
                right.push(Node::text(format!("The answer has no body.{}", location.unwrap_or_default()), TextStyle::Muted));
                return right;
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
            right.push(Node::Viewer { text: body, code: true });
            right
        }

        /// The jar's cookies for the answer's site, each with its × to drop it.
        fn cookie_rows(&self, kept: &[(usize, &cookies::Cookie)], url: &str) -> Vec<Node> {
            let host = cookies::parts(url).map(|p| p.1).unwrap_or_default();
            let quiet = Style { text_size: Some(TextSize::Xs), text_color: Some(Token::Muted), ..Style::default() };
            if kept.is_empty() {
                return vec![Node::Label { text: format!("No cookies for {host}. The ones its answers set are kept and sent with later requests to it."), style: quiet, marks: vec![] }];
            }
            let at = now();
            let mut out = vec![Node::Label { text: format!("Kept for {host} and sent with later requests to it."), style: quiet.clone(), marks: vec![] }];
            for (i, c) in kept {
                let lasts = c.expires.map_or("until cleared".to_owned(), |e| format!("for {}", span(e.saturating_sub(at))));
                let meta = format!("{} \u{b7} path {} \u{b7} {lasts}{}", c.domain, c.path, if c.secure { " \u{b7} https only" } else { "" });
                let text = bx(
                    Style { grow: true, gap: 2., ..Style::default() },
                    vec![
                        Node::Label { text: format!("{} = {}", c.name, c.value), style: Style { mono: true, text_size: Some(TextSize::Sm), ..Style::default() }, marks: vec![] },
                        Node::Label { text: meta, style: quiet.clone(), marks: vec![] },
                    ],
                    None,
                    "",
                );
                let row = Style { direction: Direction::Row, align: Some(Place::Center), gap: 8., full_width: true, padding_y: 6., ..Style::default() };
                let drop = Node::Box {
                    style: Style { padding_x: 4., padding_y: 4., radius: 4., hover: Some(Hover { background: Some(Token::Selected), text_color: None }), ..Style::default() },
                    children: vec![Node::Icon { name: "close".into(), color: Some(Token::Muted), size: Some(14.) }],
                    click: Some("cookie-drop".into()),
                    value: i.to_string(),
                    copy: None,
                    tip: Some("Drop this cookie".into()),
                    keys: vec![],
                    pick: None,
                };
                out.push(bx(row, vec![text, drop], None, ""));
            }
            let link = Style { padding_x: 6., padding_y: 2., radius: 4., text_size: Some(TextSize::Sm), text_color: Some(Token::Muted), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() };
            out.push(Node::row(vec![bx(link, vec![label_node(&format!("Clear the cookies of {host}"))], Some("cookies-clear"), url)]));
            out
        }

        fn example(&self, ci: usize, ri: usize, ei: usize) -> Option<(&Request, &model::Example)> {
            let r = self.collections.get(ci)?.1.requests.get(ri)?;
            Some((r, r.examples.get(ei)?))
        }

        /// A saved response: the request as it went, then what came back, as Postman shows an example.
        fn example_page(&self, main: &mut Vec<Node>, ci: usize, ri: usize, ei: usize) {
            let Some((_, x)) = self.example(ci, ri, ei) else { return };
            // The request as it went, every part editable as in Postman.
            let line = Style { direction: Direction::Row, align: Some(Place::Center), gap: 12., full_width: true, ..Style::default() };
            let method = Node::Label { text: x.method.clone(), style: Style { bold: true, mono: true, text_size: Some(TextSize::Sm), ..Style::default() }, marks: vec![] };
            let url = Node::Form { id: "example-url".into(), fields: vec![field("url", "", &x.url)], submit: String::new(), inline: true, change: Some("example-url".into()) };
            // As Postman's: the example's request in a new tab, to send from there.
            let try_it = Node::Box {
                style: Style { direction: Direction::Row, align: Some(Place::Center), gap: 6., height: Some(32.), padding_x: 14., radius: 6., background: Some(Token::Accent), text_color: Some(Token::Bg), text_size: Some(TextSize::Sm), bold: true, ..Style::default() },
                children: vec![Node::Icon { name: "open_in_new".into(), color: Some(Token::Bg), size: Some(16.) }, label_node("Try")],
                click: Some("example-try".into()),
                value: String::new(),
                copy: None,
                tip: Some("Open this example's request in a new tab".into()),
                keys: vec![],
                pick: None,
            };
            main.push(bx(line, vec![method, url, try_it], None, ""));
            let params = Request { url: x.url.clone(), ..Request::new("") }.params();
            let on = |kv: &[Kv]| kv.iter().filter(|k| k.on).count();
            let count = |label: &str, n: usize| if n == 0 { label.to_owned() } else { format!("{label} ({n})") };
            let tab = if matches!(self.tab, "headers" | "body") { self.tab } else { "params" };
            let tabs = vec![
                Tab { id: "params".into(), label: count("Params", on(&params)), ..Tab::default() },
                Tab { id: "headers".into(), label: count("Headers", on(&x.headers)), ..Tab::default() },
                Tab { id: "body".into(), label: if x.body.is_empty() { "Body".into() } else { "Body \u{2022}".into() }, ..Tab::default() },
            ];
            let mut left = vec![Node::Tabs { id: "tab".into(), tabs, selected: Some(tab.into()), closable: false, add: None, menu: vec![], find: false, closed: vec![], dirty: vec![] }];
            left.push(match tab {
                "headers" => pairs("example-headers", &x.headers, "Key"),
                "body" => live("example-body", vec![Field { multiline: true, wrap: true, code: true, fill: true, ..field("body", "", &x.body) }]),
                _ => pairs("example-params", &params, "Key"),
            });
            // What came back, with the status it is filed under.
            // The status as the response shows it, a pill in its class's colour; a click lists the others.
            let shown = format!("{} {}", x.status, model::reason(x.status)).trim().to_owned();
            let pill = Style { direction: Direction::Row, align: Some(Place::Center), gap: 2., padding_x: 6., padding_y: 1., radius: 4., background: Some(tone(x.status)), text_color: Some(Token::Bg), text_size: Some(TextSize::Sm), bold: true, ..Style::default() };
            let mut status = vec![Node::Box {
                style: pill,
                children: vec![label_node(&shown), Node::Icon { name: "arrow_drop_down".into(), color: Some(Token::Bg), size: Some(16.) }],
                click: Some("status-menu".into()),
                value: String::new(),
                copy: None,
                tip: Some("Status code of this example".into()),
                keys: vec![],
                pick: None,
            }];
            if self.picking_status {
                let item = |c: u16| {
                    let on = c == x.status;
                    let row = Style { direction: Direction::Row, align: Some(Place::Center), gap: 10., height: Some(28.), padding_x: 10., radius: 4., text_size: Some(TextSize::Sm), text_color: Some(if on { Token::Text } else { Token::Muted }), background: on.then_some(Token::Selected), hover: Some(Hover { background: Some(Token::Selected), text_color: Some(Token::Text) }), ..Style::default() };
                    let code = Node::Label { text: c.to_string(), style: Style { bold: true, mono: true, text_color: Some(tone(c)), ..Style::default() }, marks: vec![] };
                    bx(row, vec![code, label_node(model::reason(c))], Some("example-status"), &c.to_string())
                };
                let rows = (100..600).filter(|c| !model::reason(*c).is_empty()).map(item).collect();
                let menu = Style { width: Some(260.), absolute: true, top: Some(26.), left: Some(0.), float: true, background: Some(Token::SurfaceCard), border: Some(Token::Border), radius: 6., ..Style::default() };
                status.push(bx(menu, vec![Node::Scroll { id: "status-codes".into(), style: Style { max_height: Some(280.), padding_x: 4., padding_y: 4., ..Style::default() }, children: rows, lazy: false }], None, ""));
            }
            let head = Style { direction: Direction::Row, align: Some(Place::Center), gap: 10., ..Style::default() };
            let mut right = vec![bx(head, vec![Node::text("Response", TextStyle::Title), bx(Style::default(), status, None, "")], None, "")];
            let at = if self.answer_tab == "headers" { "headers" } else { "body" };
            let tabs = vec![Tab { id: "body".into(), label: "Body".into(), ..Tab::default() }, Tab { id: "headers".into(), label: count("Headers", on(&x.response_headers)), ..Tab::default() }];
            right.push(Node::Tabs { id: "answer".into(), tabs, selected: Some(at.into()), closable: false, add: None, menu: vec![], find: false, closed: vec![], dirty: vec![] });
            right.push(if at == "headers" {
                pairs("example-response-headers", &x.response_headers, "Key")
            } else {
                Node::Viewer { text: model::pretty(&x.response), code: true }
            });
            main.push(Node::Panes { left, right, below: self.below, movable: Some("response-place".into()) });
        }

        /// Changes the example in the open tab and keeps it.
        fn edit_example(&mut self, change: impl FnOnce(&mut model::Example)) {
            let Some(Open::Example(ci, ri, ei)) = self.current() else { return };
            let Some(x) = self.collections.get_mut(ci).and_then(|(_, c)| c.requests.get_mut(ri)).and_then(|r| r.examples.get_mut(ei)) else { return };
            change(x);
            self.save(ci);
        }

        fn settings_page(&self, main: &mut Vec<Node>, c: &Collection) {
            let tab = |id: &str, label: &str| Tab { id: id.into(), label: label.into(), ..Tab::default() };
            let tabs = vec![tab("overview", "Overview"), tab("auth", "Authorization"), tab("variables", "Variables"), tab("scripts", "Scripts")];
            main.push(Node::Tabs { id: "collection-tab".into(), tabs, selected: Some(self.collection_tab.into()), closable: false, add: None, menu: vec![], find: false, closed: vec![], dirty: vec![] });
            match self.collection_tab {
                "auth" => {
                    main.push(Node::text("Requests whose auth is Inherit use this.", TextStyle::Muted));
                    let auths = model::AUTHS[1..].iter().map(|a| a.to_string()).collect();
                    main.push(Node::row(vec![Node::Select { id: "collection-auth".into(), label: "Type".into(), options: auths, selected: Some(c.auth.label().into()), colors: vec![], search: false, note: String::new(), actions: vec![] }]));
                    auth_fields(main, "collection-auth-edit", &c.auth);
                }
                "variables" => main.push(variable_pairs("collection-variables", &c.variables)),
                "scripts" => {
                    main.push(Node::text("Runs on every request in this collection, before the request's own script.", TextStyle::Muted));
                    script_editor(main, self.script_phase, "collection-", &c.pre_script, &c.post_script);
                }
                _ => {
                    main.push(live("collection", vec![field("name", "Name", &c.name)]));
                    let n = c.requests.len();
                    main.push(Node::text(format!("{n} request{}", if n == 1 { "" } else { "s" }), TextStyle::Muted));
                    // Where it lives, by the folder's name only.
                    let ci = self.current().and_then(|o| if let Open::Settings(ci) = o { Some(ci) } else { None }).unwrap_or(usize::MAX);
                    let place = match self.collections.get(ci) {
                        _ if self.in_home(ci) => "Kept in Portix. Move it to a folder of yours to keep it in git with your project.".to_owned(),
                        Some((dir, _)) => format!("Kept in the folder {}, as collection.json and a file per request.", folder_name(dir)),
                        None => String::new(),
                    };
                    main.push(Node::text(place, TextStyle::Muted));
                }
            }
        }

        fn event(&mut self, id: &str, value: &str) {
            if !matches!(id, "drop" | "drop-request" | "run-next" | "stream-poll") {
                self.notice = None;
            }
            if id != "stream-poll" {
                self.copied = (id == "copied").then(|| value.to_owned());
            }
            let form: serde_json::Value = serde_json::from_str(value).unwrap_or_default();
            let text = |k: &str| form[k].as_str().unwrap_or_default().to_owned();
            let rows = || serde_json::from_str::<Vec<Kv>>(value).unwrap_or_default();
            let auth_from = |auth: &Auth| match auth {
                Auth::Bearer { .. } => Auth::Bearer { token: text("token") },
                Auth::Basic { .. } => Auth::Basic { username: text("username"), password: text("password") },
                Auth::ApiKey { .. } => Auth::ApiKey { key: text("key"), value: text("value") },
                Auth::Digest { .. } => Auth::Digest { username: text("username"), password: text("password") },
                Auth::Aws { .. } => Auth::Aws { access_key: text("access_key"), secret_key: text("secret_key"), region: text("region"), service: text("service"), session_token: text("session_token") },
                // The username and password are not on the form for every grant.
                Auth::OAuth2(o) => {
                    let keep = |k: &str, old: &str| form[k].as_str().unwrap_or(old).to_owned();
                    Auth::OAuth2(Box::new(OAuth2 { token_url: text("token_url"), client_id: text("client_id"), client_secret: text("client_secret"), scope: text("scope"), username: keep("username", &o.username), password: keep("password", &o.password), ..(**o).clone() }))
                }
                a => a.clone(),
            };
            let oauth_edit = |a: &mut Auth| {
                if let Auth::OAuth2(o) = a {
                    match id.trim_start_matches("collection-") {
                        "auth-grant" => o.grant = if value == "Password" { "password".into() } else { "client_credentials".into() },
                        "auth-client" => o.in_body = value == "In the body",
                        _ => (o.access_token, o.refresh_token, o.expires_at) = (String::new(), String::new(), 0),
                    }
                }
            };
            // Request opens its kinds and keeps the menu up; anything else closes it.
            self.requesting = id == "new-request-menu" && !self.requesting;
            self.adding = match id {
                "new-menu" => !self.adding,
                "new-request-menu" => true,
                _ => false,
            };
            self.picking_lang = id == "lang-menu" && !self.picking_lang;
            self.picking_status = id == "status-menu" && !self.picking_status;
            match id {
                "new-menu" | "new-request-menu" | "lang-menu" => {}
                "new-collection" => {
                    let names: Vec<String> = self.collections.iter().map(|(_, c)| c.name.clone()).collect();
                    let name = std::iter::once("New Collection".to_owned()).chain((2..).map(|n| format!("New Collection {n}"))).find(|n| !names.contains(n)).unwrap_or_default();
                    let ci = self.add(Collection { name, auth: Auth::None, ..Default::default() });
                    self.folded[0] = false;
                    self.collection_tab = "overview";
                    self.open(Open::Settings(ci));
                }
                "collection-tab" => self.collection_tab = ["overview", "auth", "variables", "scripts"].into_iter().find(|t| *t == value).unwrap_or("overview"),
                "new-http" => self.new_request(Kind::Http),
                // The example's request as a new draft, with its request's auth and settings.
                "example-try" => {
                    let Some(Open::Example(ci, ri, ei)) = self.current() else { return };
                    let Some((r, x)) = self.example(ci, ri, ei) else { return };
                    let mut tried = r.clone();
                    (tried.method, tried.url, tried.headers, tried.body) = (x.method.clone(), x.url.clone(), x.headers.clone(), x.body.clone());
                    tried.examples.clear();
                    tried.params_off.clear();
                    // An example keeps no scripts, and a folder's scripts run only once it is trusted.
                    (tried.pre_script, tried.post_script) = (String::new(), String::new());
                    self.drafts.requests.push(tried);
                    self.open(Open::Draft(self.drafts.requests.len() - 1));
                }
                "open-add" => {
                    self.drafts.requests.push(Request::new("Untitled Request"));
                    self.open(Open::Draft(self.drafts.requests.len() - 1));
                }
                "save-ask" => match self.current() {
                    Some(Open::Draft(i)) => {
                        let name = self.drafts.requests[i].name.clone();
                        self.saving = Some(Saving { draft: i, name, filter: String::new(), at: None, close: false, example: false });
                    }
                    Some(open) => self.commit(open),
                    None => {}
                },
                "save-name" | "save-filter" | "save-at" | "save-new-collection" => {
                    let picked = match id {
                        "save-at" => match self.item(value) {
                            Some(Item::Collection(ci)) => Some((ci, Vec::new())),
                            Some(Item::Folder(ci, path)) => Some((ci, path)),
                            _ => None,
                        },
                        "save-new-collection" => {
                            let n = (1..).find(|n| { let name = if *n == 1 { "New collection".to_owned() } else { format!("New collection {n}") }; !self.collections.iter().any(|(_, c)| c.name == name) }).unwrap_or(1);
                            let name = if n == 1 { "New collection".to_owned() } else { format!("New collection {n}") };
                            Some((self.add(Collection { name, auth: Auth::None, ..Default::default() }), Vec::new()))
                        }
                        _ => None,
                    };
                    if let Some(saving) = &mut self.saving {
                        match id {
                            "save-name" => saving.name = value.to_owned(),
                            "save-filter" => saving.filter = value.to_owned(),
                            _ => saving.at = picked.or(saving.at.take()),
                        }
                    }
                }
                "save-cancel" => self.saving = None,
                "save-do" => {
                    let Some(Saving { draft, mut name, at: Some((ci, folder)), close, example, .. }) = self.saving.take() else { return };
                    // Enter in the name field sends the name as typed, even within the pause after typing.
                    if !value.is_empty() {
                        name = value.to_owned();
                    }
                    let Some(mut r) = self.drafts.requests.get(draft).cloned() else { return };
                    r.name = if name.trim().is_empty() { r.name } else { name.trim().to_owned() };
                    r.folder = folder;
                    self.collections[ci].1.requests.push(r);
                    self.save(ci);
                    let saved = Open::Request(ci, self.collections[ci].1.requests.len() - 1);
                    // The draft's tab now shows the saved request, its answer kept.
                    for (o, _) in &mut self.tabs {
                        if *o == Open::Draft(draft) {
                            *o = saved;
                        }
                    }
                    self.open(saved);
                    if example {
                        self.keep_example();
                    }
                    if close {
                        self.close_open(saved);
                        self.ask_next_close();
                    }
                }
                "new-graphql" => self.new_request(Kind::Graphql),
                "new-ws" => self.new_request(Kind::Websocket),
                "new-sse" => self.new_request(Kind::Sse),
                "new-grpc" => self.new_request(Kind::Grpc),
                "new-socketio" => self.new_request(Kind::SocketIo),
                "new-mqtt" => self.new_request(Kind::Mqtt),
                "new-amqp" => self.new_request(Kind::Amqp),
                "new-kafka" => self.new_request(Kind::Kafka),
                "find" => self.find = value.to_owned(),
                "find-clear" => self.find.clear(),
                "example-url" => self.edit_example(|x| x.url = text("url")),
                "example-params" => self.edit_example(|x| {
                    let mut r = Request { url: x.url.clone(), ..Request::new("") };
                    r.set_params(rows());
                    x.url = r.url;
                }),
                "example-headers" => self.edit_example(|x| x.headers = rows()),
                "example-body" => self.edit_example(|x| x.body = text("body")),
                "example-status" => self.edit_example(|x| x.status = value.split(' ').next().and_then(|c| c.parse().ok()).unwrap_or(x.status)),
                "example-response-headers" => self.edit_example(|x| x.response_headers = rows()),
                "schema-fetch" => {
                    let Some(open) = self.current() else { return };
                    let Some((c, r)) = self.request(open) else { return };
                    let ask = Request { query: graphql::INTROSPECTION.into(), variables: "{}".into(), pre_script: String::new(), post_script: String::new(), ..r.clone() };
                    let got = fetch(&c.resolved(self.env()), &ask, &self.jar).and_then(|a| graphql::parse(&a.body));
                    self.schemas.insert(r.url.trim().to_owned(), got);
                }
                "schema-fields" => {
                    let Some(open) = self.current() else { return };
                    let (op, field) = value.split_once(':').unwrap_or_default();
                    let Some(Ok(s)) = self.request(open).and_then(|(_, r)| self.schemas.get(r.url.trim())) else { return };
                    let Some(q) = s.skeleton(op.parse().unwrap_or(0), field) else { return };
                    self.edit(|r| r.query = if r.query.trim().is_empty() { q.clone() } else { format!("{}\n\n{q}", r.query.trim_end()) });
                    self.tab = "query";
                }
                "save-example" => match self.current() {
                    Some(Open::Draft(i)) => {
                        let name = self.drafts.requests[i].name.clone();
                        self.saving = Some(Saving { draft: i, name, filter: String::new(), at: None, close: false, example: true });
                    }
                    _ => self.keep_example(),
                },
                // Keys on a line that picks: before Portix 0.1.23 they come with no file.
                "import" | "collection-open" if value.is_empty() => {}
                "import" => self.import(value),
                "collection-open" => self.open_folder(value),
                "run-next" => self.run_next(),
                "run-stop" => {
                    let going = self.run.as_mut().and_then(|run| {
                        run.running = false;
                        run.going.map(|(ri, _)| (run.ci, ri))
                    });
                    // The one going out ends as cancelled.
                    if let Some((ci, ri)) = going {
                        if let Some(at) = self.sending.iter().position(|s| s.0 == Open::Request(ci, ri)) {
                            http::cancel(self.sending.remove(at).1);
                        }
                        let name = self.collections.get(ci).and_then(|(_, c)| c.requests.get(ri)).map_or(String::new(), |r| r.name.clone());
                        self.run_took(ri, name, Err(&"Cancelled.".to_owned()));
                    }
                }
                "run-start" => {
                    if let Some(run) = &self.run {
                        self.start_run(run.ci, run.folder.clone());
                    }
                }
                // A row of the run opens its request, while it is still that request.
                "run-results" => {
                    let at = self.run.as_ref().and_then(|run| Some((run.ci, run.ran.get(value.parse::<usize>().ok()?)?)));
                    if let Some((ci, r)) = at
                        && self.collections.get(ci).and_then(|(_, c)| c.requests.get(r.ri)).is_some_and(|q| q.name == r.name)
                    {
                        self.open(Open::Request(ci, r.ri));
                    }
                }
                "tree-fold" => {
                    if let Some(k) = self.fold_key(value) {
                        if !self.shut.remove(&k) {
                            self.shut.insert(k);
                        }
                        if let Err(e) = storage::set(FOLDS, &serde_json::to_string(&self.shut).unwrap_or_default()) {
                            self.notice = Some((format!("Could not keep which folders are open: {e}"), true));
                        }
                    }
                }
                "tree" => match self.item(value) {
                    Some(Item::Collection(ci)) => self.open(Open::Settings(ci)),
                    Some(Item::Request(ci, ri)) => self.open(Open::Request(ci, ri)),
                    Some(Item::Example(ci, ri, ei)) => self.open(Open::Example(ci, ri, ei)),
                    Some(Item::Folder(ci, path)) => {
                        let c = &mut self.collections[ci].1;
                        let fi = c.folders.iter().position(|f| f.path == path).unwrap_or_else(|| {
                            c.folders.push(Folder { path, ..Folder::default() });
                            c.folders.len() - 1
                        });
                        self.open(Open::Folder(ci, fi));
                    }
                    None => {}
                },
                "open" => {
                    if let Some(i) = value.parse::<usize>().ok().filter(|i| *i < self.tabs.len()) {
                        self.open(self.tabs[i].0);
                    }
                }
                "open-reopen" => {
                    if let Some(open) = value.parse::<usize>().ok().and_then(|i| self.closed.get(i)).map(|(o, _)| *o) {
                        self.closed.retain(|(o, _)| *o != open);
                        if !self.tab_label(open).is_empty() {
                            self.open(open);
                        }
                    }
                }
                "open-close" => {
                    if let Ok(i) = value.parse::<usize>() {
                        self.close_tabs(vec![i], false);
                    }
                }
                "open-menu" => {
                    let Some(i) = form["item"].as_str().and_then(|i| i.parse::<usize>().ok()).filter(|i| *i < self.tabs.len()) else { return };
                    let all = (0..self.tabs.len()).collect::<Vec<_>>();
                    let (picked, force) = match form["action"].as_str().unwrap_or_default() {
                        "Close" => (vec![i], false),
                        "Force close" => (vec![i], true),
                        "Close others" => (all.into_iter().filter(|t| *t != i).collect(), false),
                        "Close to the right" => (all[i + 1..].to_vec(), false),
                        "Close all" => (all, false),
                        "Force close all" => (all, true),
                        _ => return,
                    };
                    self.close_tabs(picked, force);
                }
                "closing-save" => {
                    let Some(&first) = self.closing.first() else { return };
                    self.closing.remove(0);
                    if let Open::Draft(i) = first {
                        self.open(first);
                        let name = self.drafts.requests[i].name.clone();
                        self.saving = Some(Saving { draft: i, name, filter: String::new(), at: None, close: true, example: false });
                    } else {
                        self.commit(first);
                        self.close_open(first);
                        self.ask_next_close();
                    }
                }
                "closing-discard" => {
                    if !self.closing.is_empty() {
                        let gone = self.closing.remove(0);
                        self.close_open(gone);
                    }
                    self.ask_next_close();
                }
                "closing-cancel" => self.closing.clear(),
                "tree-rename" => {
                    let name = text("name").trim().to_owned();
                    let item = self.renaming.take().and_then(|i| self.item(&i));
                    if name.is_empty() {
                        return;
                    }
                    match item {
                        Some(Item::Request(ci, ri)) => {
                            if let Some((_, w)) = self.work.iter_mut().find(|(o, _)| *o == Open::Request(ci, ri)) {
                                w.name = name.clone();
                            }
                            self.collections[ci].1.requests[ri].name = name;
                        }
                        Some(Item::Collection(ci)) => self.collections[ci].1.name = name,
                        Some(Item::Example(ci, ri, ei)) => self.collections[ci].1.requests[ri].examples[ei].name = name,
                        _ => return,
                    }
                    if let Some(Item::Request(ci, _) | Item::Collection(ci) | Item::Example(ci, ..)) = item {
                        self.save(ci);
                    }
                }
                "method" => self.edit(|r| r.method = value.to_owned()),
                // A cURL command pasted into the address fills the whole request, as in Postman.
                "url" | "send" if text("url").trim_start().starts_with("curl ") => match curl::parse(&text("url")) {
                    Some((new, left_out)) => {
                        self.edit(|r| *r = Request { name: r.name.clone(), folder: std::mem::take(&mut r.folder), pre_script: std::mem::take(&mut r.pre_script), post_script: std::mem::take(&mut r.post_script), examples: std::mem::take(&mut r.examples), ..new.clone() });
                        let note = if left_out.is_empty() { String::new() } else { format!(" Left out: {}.", left_out.join(", ")) };
                        let choose = choose_again(std::slice::from_ref(&new));
                        self.notice = Some((format!("Filled in from the cURL command.{note}{choose}"), false));
                    }
                    None => self.notice = Some(("That cURL command has no address to send to.".into(), true)),
                },
                "url" => self.edit(|r| r.url = text("url").trim().to_owned()),
                // Cmd+Enter while its request goes stops it, as Cancel does.
                "send" if self.current().is_some_and(|o| self.sending.iter().any(|s| s.0 == o)) => self.cancel_send(),
                "send" => {
                    // Cmd+Enter sends no fields: the address is as last typed.
                    if !value.is_empty() {
                        self.edit(|r| r.url = text("url").trim().to_owned());
                    }
                    if self.current().and_then(|o| self.request(o)).is_some_and(|(_, r)| r.kind.streams()) {
                        self.connect();
                    } else {
                        self.send();
                    }
                }
                "ws-message" => self.edit(|r| {
                    if matches!(r.kind, Kind::Mqtt | Kind::Amqp | Kind::Kafka) {
                        r.subscribe = text("subscribe");
                        return;
                    }
                    r.body = text("body");
                    if r.kind == Kind::SocketIo {
                        r.event = text("event");
                    }
                }),
                "broker-message" => self.edit(|r| {
                    r.event = text("event");
                    r.body = text("body");
                    if r.kind == Kind::Amqp {
                        r.exchange = text("exchange");
                    }
                    if r.kind == Kind::Kafka {
                        r.kafka.key = text("kafka-key");
                        r.kafka.partition = text("kafka-partition").trim().to_owned();
                    }
                }),
                "amqp-consume" => self.amqp_consume(),
                "kafka-consume" => self.kafka_consume(),
                "kafka-acks" => self.edit(|r| r.kafka.no_acks = value == "No acks"),
                "kafka-from" => self.edit(|r| r.kafka.from_start = value == "From the start"),
                "mqtt-retain" => self.edit(|r| r.retain = value == "Retained"),
                "mqtt-qos" => self.edit(|r| r.qos = qos_of(value)),
                "mqtt-client" => self.edit(|r| r.mqtt.client_id = text("mqtt-client").trim().to_owned()),
                "mqtt-keep-alive" => self.edit(|r| r.mqtt.keep_alive = text("mqtt-keep-alive").trim().parse().ok()),
                "mqtt-clean" => self.edit(|r| r.mqtt.keep_session = value == "Off"),
                "mqtt-will" => self.edit(|r| {
                    r.mqtt.will_topic = text("will-topic");
                    r.mqtt.will_message = text("will-message");
                }),
                "will-qos" => self.edit(|r| r.mqtt.will_qos = qos_of(value)),
                "will-retain" => self.edit(|r| r.mqtt.will_retain = value == "Retained"),
                "mqtt-subscribe" => self.mqtt_subscribe(),
                "rpc" => self.edit(|r| r.rpc = value.to_owned()),
                "grpc-example" => {
                    let Some(open) = self.current() else { return };
                    let rpc = self.request(open).map(|(_, r)| r.rpc.clone()).unwrap_or_default();
                    if let Ok(m) = self.pool(open, false).and_then(|p| grpc::method(&p, &rpc)) {
                        self.edit(|r| r.body = grpc::example(&m));
                    }
                }
                "grpc-reflect" => {
                    self.edit(|r| r.proto = None);
                    if let Some(open) = self.current() {
                        let _ = self.pool(open, true);
                    }
                }
                "proto-file" => {
                    self.edit(|r| r.proto = Some(value.to_owned()));
                    if let Some(open) = self.current() {
                        let _ = self.pool(open, true);
                    }
                }
                "proto" => self.edit(|r| r.proto = Some(text("proto"))),
                "ws-send" => self.ws_send(),
                "stream-poll" => self.poll(),
                "send-cancel" => self.cancel_send(),
                "stream-clear" => {
                    let open = self.current();
                    if let Some((_, l)) = self.live.iter_mut().find(|(o, _)| Some(*o) == open) {
                        l.lines.clear();
                    }
                }
                "params" => self.edit(|r| r.set_params(rows())),
                "headers" => self.edit(|r| r.headers = rows()),
                "auth" => self.edit(|r| r.auth = Auth::from_label(value)),
                "auth-edit" => self.edit(|r| r.auth = auth_from(&r.auth)),
                "auth-grant" | "auth-client" | "auth-forget" => self.edit(|r| oauth_edit(&mut r.auth)),
                "collection-auth-grant" | "collection-auth-client" | "collection-auth-forget" => self.edit_collection(|c| oauth_edit(&mut c.auth)),
                "auth-token" | "collection-auth-token" => {
                    let open = match (id, self.current(), self.collection_index()) {
                        ("auth-token", Some(open), _) => Some(open),
                        (_, _, Some(ci)) => Some(Open::Settings(ci)),
                        _ => None,
                    };
                    // Done shows in the token's line under the button.
                    if let Some(Err(e)) = open.map(|open| self.token(open, true)) {
                        self.notice = Some((e, true));
                    }
                }
                "body-mode" => self.edit(|r| {
                    r.body_mode = match value {
                        "form-data" => BodyMode::Multipart,
                        "x-www-form-urlencoded" => BodyMode::Form,
                        "binary" => BodyMode::File,
                        "raw" if r.body_mode.raw().is_some() => r.body_mode,
                        "raw" => BodyMode::Json,
                        _ => BodyMode::None,
                    }
                }),
                "beautify" => {
                    let pretty = self.current().and_then(|o| self.request(o)).and_then(|(_, r)| model::beautify(&r.body));
                    match pretty {
                        Some(body) => self.edit(|r| r.body = body),
                        None => self.notice = Some((if self.current().and_then(|o| self.request(o)).is_some_and(|(_, r)| r.kind == Kind::Http) { "The body is not valid JSON." } else { "The message is not valid JSON." }.into(), true)),
                    }
                }
                "body-lang" => self.edit(|r| r.body_mode = model::RAW.iter().find(|m| m.1 == value).map_or(BodyMode::Json, |m| m.0)),
                "body" => self.edit(|r| r.body = text("body")),
                "form" => self.edit(|r| r.form = rows()),
                "form-data" => self.edit(|r| r.form_data = rows()),
                "file-add" => self.edit(|r| r.files.push(Kv::new("file", value))),
                "file-drop" => self.edit(|r| {
                    if let Some(i) = value.parse::<usize>().ok().filter(|i| *i < r.files.len()) {
                        r.files.remove(i);
                    }
                }),
                k if k.starts_with("file-key-") => {
                    let i = k["file-key-".len()..].parse::<usize>().unwrap_or(usize::MAX);
                    let key = text("key");
                    self.edit(|r| {
                        if let Some(f) = r.files.get_mut(i) {
                            f.key = key;
                        }
                    })
                }
                "binary-file" => self.edit(|r| r.file = value.to_owned()),
                "timeout" => self.edit(|r| r.settings.timeout_ms = text("timeout").trim().parse::<u32>().map_or(0, |ms| ms.min(600_000))),
                "proxy" => self.edit(|r| r.settings.proxy = text("proxy").trim().to_owned()),
                "follow-redirects" => self.edit(|r| r.settings.follow_redirects = value == "On"),
                "http-version" if model::HTTP_VERSIONS.contains(&value) => self.edit(|r| r.settings.http_version = if value == model::HTTP_VERSIONS[0] { String::new() } else { value.into() }),
                "verify-tls" => self.edit(|r| r.settings.verify_tls = value == "On"),
                "query" => self.edit(|r| r.query = text("query")),
                "variables" => self.edit(|r| r.variables = text("variables")),
                "tab" => self.tab = ["params", "body", "headers", "auth", "scripts", "query", "variables", "schema", "settings", "message", "definition", "will"].into_iter().find(|t| *t == value).unwrap_or("params"),
                "answer" => self.answer_tab = ["headers", "tests", "cookies", "preview"].into_iter().find(|t| *t == value).unwrap_or("body"),
                "script-phase" => self.script_phase = if value == "Post-response" { "post" } else { "pre" },
                // What the user types is theirs, so it is trusted as it is typed; no other script is.
                "pre-script" | "post-script" | "collection-pre-script" | "collection-post-script" | "folder-pre-script" | "folder-post-script" => {
                    let typed = text("script");
                    match id {
                        "pre-script" => self.edit(|r| r.pre_script = typed.clone()),
                        "post-script" => self.edit(|r| r.post_script = typed.clone()),
                        "collection-pre-script" => self.edit_collection(|c| c.pre_script = typed.clone()),
                        "collection-post-script" => self.edit_collection(|c| c.post_script = typed.clone()),
                        _ => {
                            let Some(Open::Folder(ci, fi)) = self.current() else { return };
                            let Some(f) = self.collections.get_mut(ci).and_then(|(_, c)| c.folders.get_mut(fi)) else { return };
                            *(if id == "folder-pre-script" { &mut f.pre_script } else { &mut f.post_script }) = typed.clone();
                            self.save(ci);
                        }
                    }
                    if let Some(ci) = self.collection_index() {
                        self.trust(ci, Some(&typed), false);
                    }
                }
                "tree-menu" => {
                    let id = form["item"].as_str().unwrap_or_default();
                    match (self.item(id), form["action"].as_str().unwrap_or_default()) {
                        (Some(_), "Rename") => self.renaming = Some(id.to_owned()),
                        (Some(Item::Collection(ci)), "Move to folder…") => self.move_to(ci, form["path"].as_str().unwrap_or_default()),
                        (Some(Item::Example(ci, ri, ei)), "Delete") => {
                            let name = self.collections[ci].1.requests[ri].examples.remove(ei).name;
                            self.forget(
                                |o| o == Open::Example(ci, ri, ei),
                                |o| match o {
                                    Open::Example(c, r, e) if c == ci && r == ri && e > ei => Open::Example(c, r, e - 1),
                                    o => o,
                                },
                            );
                            self.save(ci);
                            self.notice = Some((format!("Deleted {name}."), false));
                        }
                        (Some(Item::Request(ci, ri)), "Delete") => self.dropping_request = Some((ci, ri)),
                        (Some(Item::Collection(ci)), "Delete") => self.dropping = Some(ci),
                        (Some(Item::Collection(ci)), "Share") => self.sharing = Some(ci),
                        (Some(Item::Collection(ci)), "Reload") => self.reload(ci),
                        (Some(Item::Collection(ci)), "Run") => self.start_run(ci, Vec::new()),
                        (Some(Item::Folder(ci, path)), "Run") => self.start_run(ci, path),
                        (Some(Item::Collection(ci)), "Add request") => self.new_request_in(Kind::Http, ci, Vec::new()),
                        (Some(Item::Folder(ci, folder)), "Add request") => self.new_request_in(Kind::Http, ci, folder),
                        (Some(Item::Collection(ci)), "Duplicate") => {
                            let mut c = self.collections[ci].1.clone();
                            c.name += " copy";
                            let at = self.add(c);
                            self.open(Open::Settings(at));
                        }
                        (Some(Item::Folder(ci, path)), "Duplicate") => {
                            let (requests, folders, name) = (inside(&self.collections[ci].1, &path), folders_in(&self.collections[ci].1, &path), format!("{} copy", path[path.len() - 1]));
                            self.paste(ci, path[..path.len() - 1].to_vec(), name, requests, folders);
                        }
                        (Some(Item::Request(ci, ri)), "Duplicate") => {
                            let c = &mut self.collections[ci].1;
                            let mut r = c.requests[ri].clone();
                            r.name += " copy";
                            c.requests.insert(ri + 1, r);
                            // The tabs after it point one further on now.
                            self.forget(|_| false, |o| match o {
                                Open::Request(c, r) if c == ci && r > ri => Open::Request(c, r + 1),
                                Open::Example(c, r, e) if c == ci && r > ri => Open::Example(c, r + 1, e),
                                o => o,
                            });
                            self.save(ci);
                            self.open(Open::Request(ci, ri + 1));
                        }
                        (Some(Item::Request(ci, ri)), "Copy") => self.clip = Some(Clip::Request(Box::new(self.collections[ci].1.requests[ri].clone()))),
                        (Some(Item::Collection(ci)), "Copy") => {
                            // Pasted it is a folder, so the collection's scripts become that folder's.
                            let c = &self.collections[ci].1;
                            let own = Folder { path: vec![], pre_script: c.pre_script.clone(), post_script: c.post_script.clone() };
                            let folders = c.folders.iter().cloned().chain((!own.pre_script.is_empty() || !own.post_script.is_empty()).then_some(own)).collect();
                            self.clip = Some(Clip::Folder(c.name.clone(), c.requests.clone(), folders));
                        }
                        (Some(Item::Folder(ci, path)), "Copy") => self.clip = Some(Clip::Folder(path[path.len() - 1].clone(), inside(&self.collections[ci].1, &path), folders_in(&self.collections[ci].1, &path))),
                        (Some(Item::Collection(ci) | Item::Folder(ci, _)), "Paste") => {
                            let at = match self.item(id) {
                                Some(Item::Folder(_, path)) => path,
                                _ => Vec::new(),
                            };
                            match self.clip.clone() {
                                Some(Clip::Folder(name, requests, folders)) => self.paste(ci, at, name, requests, folders),
                                Some(Clip::Request(mut r)) => {
                                    r.folder = at;
                                    self.collections[ci].1.requests.push(*r);
                                    self.save(ci);
                                    self.open(Open::Request(ci, self.collections[ci].1.requests.len() - 1));
                                }
                                None => {}
                            }
                        }
                        _ => {}
                    }
                }
                "tree-move" => self.move_item(form["item"].as_str().unwrap_or_default(), form["to"].as_str().unwrap_or_default()),
                "drop-request" => {
                    if let (Some((ci, ri)), "yes") = (self.dropping_request.take(), value) {
                        self.delete_request(ci, ri);
                    }
                }
                "collection" => {
                    let name = text("name");
                    if !name.trim().is_empty() {
                        self.edit_collection(|c| c.name = name.trim().to_owned());
                    }
                }
                "collection-variables" => self.edit_collection(|c| c.variables = rows()),
                // Portix sends the sidebar's width as it is let go after a drag.
                "sidebar" if value.parse::<f32>().is_ok() => self.side_width = value.parse().unwrap_or(240.),
                "sidebar" | "sidebar-toggle" => {
                    self.hide_side = if id == "sidebar" { value == "shut" } else { !self.hide_side };
                    let _ = storage::set(SIDEBAR, if self.hide_side { "hidden" } else { "" });
                }
                "response-place" => {
                    self.below = value == "below";
                    let _ = storage::set(PLACE, if self.below { "below" } else { "" });
                }
                // A value edited in a `{{name}}` card.
                "variable" => {
                    let (key, value) = (text("key"), text("value"));
                    let set = |vars: &mut Vec<Kv>| vars.iter_mut().filter(|v| v.key == key).for_each(|v| v.value = value.clone());
                    let name = self.environment.clone();
                    if let Some(e) = self.environments.iter_mut().find(|e| e.name == name && e.variables.iter().any(|v| v.on && v.key == key)) {
                        set(&mut e.variables);
                        self.save_envs();
                    } else if let Some(Open::Draft(_)) = self.current() {
                        set(&mut self.drafts.variables);
                    } else {
                        self.edit_collection(|c| set(&mut c.variables));
                    }
                }
                "collection-auth" => self.edit_collection(|c| c.auth = Auth::from_label(value)),
                "collection-auth-edit" => self.edit_collection(|c| c.auth = auth_from(&c.auth)),
                "export" => {
                    self.sharing = None;
                    self.notice = Some((format!("Exported to {value}."), false));
                }
                "share-cancel" => self.sharing = None,
                "code-open" => {
                    self.coding = true;
                    // A pasted .proto compiles here, so the snippet knows the file.
                    if let Some(open) = self.current().filter(|&o| self.request(o).is_some_and(|(_, r)| r.kind == Kind::Grpc && r.proto.is_some())) {
                        let _ = self.pool(open, false);
                    }
                }
                "code-dialog" => self.coding = false,
                "code-lang" if snippet::LANGS.contains(&value) => {
                    self.code_lang = value.into();
                    let _ = storage::set(LANG, value);
                }
                "share-format" => self.share_format = export::FORMATS.iter().find(|f| f.0 == value).map_or("Postman", |f| f.0),
                "drop-ask" => self.dropping = self.collection_index(),
                "side-collections" => self.folded[0] = !self.folded[0],
                "side-environments" => self.folded[1] = !self.folded[1],
                "side-history" => self.folded[2] = !self.folded[2],
                // A copy to change and send again, in a tab of its own.
                "history" => {
                    if let Some(s) = value.parse::<usize>().ok().and_then(|i| self.history.get(i)) {
                        self.drafts.requests.push(s.request.clone());
                        self.open(Open::Draft(self.drafts.requests.len() - 1));
                    }
                }
                "history-menu" => {
                    match (form["item"].as_str().and_then(|i| i.parse::<usize>().ok()), form["action"].as_str()) {
                        (Some(i), Some("Delete")) if i < self.history.len() => drop(self.history.remove(i)),
                        (_, Some("Clear history")) => self.history.clear(),
                        _ => return,
                    }
                    self.save_kept();
                }
                "cookie-drop" => {
                    if let Some(i) = value.parse::<usize>().ok().filter(|i| *i < self.jar.len()) {
                        self.jar.remove(i);
                        self.save_kept();
                    }
                }
                "cookies-clear" => {
                    let gone: Vec<usize> = cookies::for_host(&self.jar, value).into_iter().map(|(i, _)| i).collect();
                    let mut i = 0;
                    self.jar.retain(|_| (!gone.contains(&i), i += 1).0);
                    self.save_kept();
                }
                "environment" => {
                    self.environment = if value == NO_ENV { String::new() } else { value.to_owned() };
                    self.save_envs();
                }
                "env-add" => {
                    let name = (1..).map(|n| format!("Environment {n}")).find(|n| !self.environments.iter().any(|e| e.name == *n)).unwrap_or_default();
                    self.environments.push(Environment { name, variables: vec![] });
                    self.folded[1] = false;
                    self.save_envs();
                    self.open(Open::Environment(self.environments.len() - 1));
                }
                "env-open" => {
                    if let Some(i) = value.parse().ok().filter(|i| *i < self.environments.len()) {
                        self.open(Open::Environment(i));
                    }
                }
                "env" | "env-vars" => {
                    let Some(Open::Environment(i)) = self.current() else { return };
                    let Some(e) = self.environments.get_mut(i) else { return };
                    if id == "env-vars" {
                        e.variables = rows();
                    } else {
                        let name = text("name");
                        if self.environment == e.name {
                            self.environment = name.clone();
                        }
                        e.name = name;
                    }
                    self.save_envs();
                }
                "env-drop-ask" => self.dropping_env = self.current().and_then(|o| if let Open::Environment(i) = o { Some(i) } else { None }),
                "env-drop" => {
                    if let (Some(i), "yes") = (self.dropping_env.take().filter(|i| *i < self.environments.len()), value) {
                        if self.environments.remove(i).name == self.environment {
                            self.environment.clear();
                        }
                        self.forget(|o| o == Open::Environment(i), |o| match o {
                            Open::Environment(j) if j > i => Open::Environment(j - 1),
                            o => o,
                        });
                        self.save_envs();
                    }
                }
                "trust" => {
                    if let Some(ci) = self.trusting.take().filter(|ci| *ci < self.collections.len()) {
                        let name = self.collections[ci].1.name.clone();
                        self.notice = Some(if value == "yes" {
                            self.trust(ci, None, true);
                            (format!("Trusted the scripts of {name}. Send again to run them."), false)
                        } else {
                            (format!("The scripts of {name} are not trusted, so requests that run them are not sent."), false)
                        });
                    }
                }
                "vet" => {
                    if let Some(ci) = self.vetting.take().filter(|ci| *ci < self.collections.len()) {
                        let c = &mut self.collections[ci].1;
                        self.notice = Some(if value == "yes" {
                            let n = c.script_count();
                            c.drop_scripts();
                            (format!("Removed {n} script{} from {}.", if n == 1 { "" } else { "s" }, c.name), false)
                        } else {
                            (format!("Kept the scripts of {}. They run on every Send.", c.name), false)
                        });
                        if value == "yes" {
                            self.save(ci);
                        }
                    }
                }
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
                main.push(live(id, vec![field("username", "Username", username), Field { secret: true, reveal: true, ..field("password", "Password", password) }]))
            }
            Auth::ApiKey { key, value } => main.push(live(id, vec![field("key", "Header", key), field("value", "Value", value)])),
            Auth::Digest { username, password } => {
                main.push(live(id, vec![field("username", "Username", username), Field { secret: true, reveal: true, ..field("password", "Password", password) }]));
                main.push(Node::text("Sent after the server's 401 names its challenge.", TextStyle::Muted));
            }
            Auth::Aws { access_key, secret_key, region, service, session_token } => main.push(live(
                id,
                vec![
                    field("access_key", "Access key ID", access_key),
                    Field { secret: true, reveal: true, ..field("secret_key", "Secret access key", secret_key) },
                    field("region", "Region", region),
                    field("service", "Service", service),
                    Field { secret: true, reveal: true, ..field("session_token", "Session token", session_token) },
                ],
            )),
            Auth::OAuth2(o) => {
                let pre = id.trim_end_matches("-edit");
                let password = o.grant == "password";
                main.push(Node::row(vec![
                    Node::Select { id: format!("{pre}-grant"), label: "Grant".into(), options: vec!["Client credentials".into(), "Password".into()], selected: Some(if password { "Password" } else { "Client credentials" }.into()), colors: vec![], search: false, note: String::new(), actions: vec![] },
                    Node::Select { id: format!("{pre}-client"), label: "Client sent".into(), options: vec!["As a Basic auth header".into(), "In the body".into()], selected: Some(if o.in_body { "In the body" } else { "As a Basic auth header" }.into()), colors: vec![], search: false, note: String::new(), actions: vec![] },
                ]));
                let mut fields = vec![field("token_url", "Token URL", &o.token_url), field("client_id", "Client ID", &o.client_id), Field { secret: true, reveal: true, ..field("client_secret", "Client secret", &o.client_secret) }, field("scope", "Scope", &o.scope)];
                if password {
                    fields.extend([field("username", "Username", &o.username), Field { secret: true, reveal: true, ..field("password", "Password", &o.password) }]);
                }
                main.push(live(id, fields));
                let t = now();
                let state = match () {
                    _ if o.access_token.is_empty() => "No token yet. Send asks for one.".to_owned(),
                    _ if o.expires_at == 0 => "Holding a token; the server did not say for how long.".to_owned(),
                    _ if o.fresh(t) => format!("Holding a token, good for {} more.", span(o.expires_at - t)),
                    _ => "The token ran out. Send asks for a new one.".to_owned(),
                };
                let mut row = vec![Node::Button { id: format!("{pre}-token"), label: "Get new access token".into(), primary: false }];
                if !o.access_token.is_empty() {
                    row.push(Node::Button { id: format!("{pre}-forget"), label: "Forget token".into(), primary: false });
                }
                main.push(Node::row(row));
                main.push(Node::text(state, TextStyle::Muted));
            }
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

#[cfg(test)]
mod tests {
    #[test]
    fn keys_read_as_the_platform_names_them() {
        for mac in ["/Users/ann", "/private/tmp/x/home2", ""] {
            assert!(super::mac_home(mac), "{mac}");
        }
        for ctrl in ["C:\\Users\\ann", "D:/ann", "/home/ann", "/root"] {
            assert!(!super::mac_home(ctrl), "{ctrl}");
        }
    }
}
