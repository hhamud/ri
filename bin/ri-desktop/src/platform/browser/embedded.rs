//! UI-thread-only per-session browser pages, authorization, deadlines and wire
//! replies. Every conversation keeps its own non-persistent view, so a
//! background agent drives its page without borrowing the one on screen.
use super::command::{BrowserCommand, Screen};
use gpui::{Bounds, Pixels, Window};
use ri_sdk::protocol::{ClientMessage, ServerMessage, client::PanelImage};
use serde::Deserialize;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

/// What the host did with an inbound server message. `NotBrowser` messages
/// fall through to normal routing; browser messages never do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intercept {
    NotBrowser,
    /// Answered here — a refusal, a cancel, a malformed command. The window
    /// owes this command nothing.
    Answered,
    /// Accepted, so the agent is driving that session's own page. The caller
    /// updates only that session's panel state; whether the page is composited
    /// depends on which conversation the reader is looking at. `page` is the URL
    /// the host accepted, which the address bar and canvas follow, and is `None`
    /// for commands that move nothing.
    Driving {
        session: String,
        page: Option<String>,
    },
}

/// One reply from `native/browser.m`, already in the shape the protocol
/// expects. Fields the bridge omits depend on the command: errors carry
/// `error`, page commands carry `text`/`outer_html`/`image`, the rest are bare.
#[derive(Debug, Default, Deserialize)]
struct NativeReply {
    #[serde(default)]
    request_id: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    outer_html: Option<String>,
    #[serde(default)]
    image: Option<PanelImage>,
    /// Set by an event the view reports on its own rather than an answer to a
    /// command, so it arrives outside any request's deadline.
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    can_go_back: bool,
    #[serde(default)]
    can_go_forward: bool,
}

#[derive(Clone, Default)]
struct SessionBrowser(Rc<RefCell<Host>>);

/// Whether a command has reached the native view yet. One accepted before the
/// panel is painted waits in this state, which is what lets a deadline say
/// whether it never ran or merely ran out of time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Dispatched {
    #[default]
    Waiting,
    Sent,
}

struct Pending {
    id: String,
    command: BrowserCommand,
    dispatched: Dispatched,
    deadline: Instant,
}
#[derive(Default)]
struct Host {
    native: Native,
    /// What the view is showing, kept here rather than read back from the
    /// address bar: a preview is not `about:blank`, and WebKit can lose the
    /// document at any moment without the app asking it to.
    screen: Screen,
    /// Set when WebKit reported that the document is gone. The next paint puts
    /// the screen back instead of leaving a blank view that refuses every
    /// command with a JavaScript exception.
    restore: bool,
    location: BrowserLocation,
    location_changed: bool,
    pending: Option<Pending>,
    replies: VecDeque<ClientMessage>,
}

/// The event `native/browser.m` queues when WebKit restarts the web content
/// process: the view survives, the document in it does not.
const LOST_EVENT: &str = "terminated";

/// Request id for the reload that puts a lost page back. It belongs to no
/// agent command, so its reply is dropped rather than matched.
const RESTORE_REQUEST: &str = "restore";

/// What a page command is told while the document it wanted is being put back,
/// instead of WebKit's "A JavaScript exception occurred" from evaluating
/// against a view whose page is gone.
const LOST_PAGE: &str = "The browser page was lost and is being restored; retry the command";

/// How long one command may stay in flight before this side answers for it.
///
/// It must stay under the server's tool timeout (30 s by default, clamped to
/// 60 by the caller): the server is the one that reports to the agent, so a
/// deadline of our own that outlives it is never heard. When the two were
/// inverted the desktop's explanation arrived 15 s after the server had
/// already given up, and every failure read as an unexplained silence.
const COMMAND_DEADLINE: Duration = Duration::from_secs(20);

/// What a deadline says about its own command. One that never reached the view
/// has a reason worth naming; one that ran only needs to say it ran out of time.
fn timeout_message(dispatched: Dispatched) -> &'static str {
    match dispatched {
        Dispatched::Sent => "Browser operation timed out",
        Dispatched::Waiting => {
            "The browser view never appeared, so the command did not run; the desktop app did not paint its Browser panel"
        }
    }
}

fn failure(id: String, message: &str) -> ClientMessage {
    ClientMessage::PanelActionAck {
        request_id: id,
        ok: false,
        error: Some(message.into()),
    }
}
/// The wire answer for one completed native command. The bridge's own error
/// wins over the command's shape, and a snapshot command always answers with
/// one: a snapshot whose fields are all `None` is still the page it read, while
/// an ack would leave the server waiting on content that already arrived.
fn answer(id: String, command: &BrowserCommand, reply: NativeReply) -> ClientMessage {
    if let Some(error) = reply.error {
        return failure(id, &error);
    }
    if command.returns_snapshot() {
        ClientMessage::PanelSnapshot {
            request_id: id,
            text: reply.text,
            outer_html: reply.outer_html,
            image: reply.image,
        }
    } else {
        ClientMessage::PanelActionAck {
            request_id: id,
            ok: true,
            error: None,
        }
    }
}

impl Host {
    fn cancel(&mut self, message: &str) {
        if let Some(pending) = self.pending.take() {
            self.native.cancel();
            self.replies.push_back(failure(pending.id, message));
        }
    }
    fn reset(&mut self) {
        self.cancel("Browser closed or its session ended");
        self.native = Native::default();
        self.screen = Screen::Empty;
        self.restore = false;
        self.location = BrowserLocation::default();
    }
    /// The load a repaint owes the view, if any. A preview has no address, so
    /// nothing a repaint knows how to load may take its place — including the
    /// `about:blank` its own command left in the address bar.
    fn next_load(&mut self, url: &str) -> Option<String> {
        match &self.screen {
            Screen::Preview(_) => None,
            Screen::Address(loaded) if !super::navigation::needs_navigation(Some(loaded), url) => {
                None
            }
            _ if super::navigation::valid_address(url) => {
                self.screen = Screen::Address(url.to_owned());
                Some(url.to_owned())
            }
            _ => None,
        }
    }
    /// The command that puts back what was on screen before it was lost, taken
    /// once so a run of lost documents does not reload the page in a loop.
    fn take_restore(&mut self) -> Option<BrowserCommand> {
        if !std::mem::take(&mut self.restore) {
            return None;
        }
        self.screen.restore()
    }
    /// One reply or event from the bridge, matched to the command it answers.
    fn deliver(&mut self, reply: Result<NativeReply, serde_json::Error>) {
        if let Ok(known) = &reply
            && known.event.as_deref() == Some(LOST_EVENT)
        {
            self.restore = true;
            return;
        }
        if let Ok(known) = &reply {
            if known.event.as_deref() == Some("location") {
                if let Some(url) = &known.url {
                    self.location_changed = true;
                    self.location = BrowserLocation {
                        url: url.clone(),
                        can_go_back: known.can_go_back,
                        can_go_forward: known.can_go_forward,
                    };
                    if !matches!(self.screen, Screen::Preview(_)) {
                        self.screen = Screen::Address(url.clone());
                    }
                }
                return;
            }
            if self
                .pending
                .as_ref()
                .is_some_and(|p| p.id != known.request_id)
            {
                return;
            }
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        match reply {
            Ok(reply) if reply.request_id == pending.id => {
                self.replies
                    .push_back(answer(pending.id, &pending.command, reply));
            }
            // A reply we cannot read carries no id to match on. Only one command
            // is ever in flight, so it can only belong to that one: fail it now
            // rather than let the deadline expire on an already-lost answer.
            Ok(_) => {}
            Err(_) => self
                .replies
                .push_back(failure(pending.id, "Invalid native browser reply")),
        }
    }
}
/// The URL and WebKit back/forward availability of one session's page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserLocation {
    pub url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

#[derive(Default)]
struct Sessions {
    pages: HashMap<String, SessionBrowser>,
    visible: Option<String>,
    replies: VecDeque<ClientMessage>,
}

/// One isolated, non-persistent WKWebView per session. The registry never
/// reassigns a view: switching only changes which retained view is composited.
#[derive(Clone, Default)]
pub struct EmbeddedBrowser(Rc<RefCell<Sessions>>);

fn message_session(message: &ServerMessage) -> Option<&str> {
    match message {
        ServerMessage::PanelNavigate { session_id, .. }
        | ServerMessage::PanelToolCommand { session_id, .. } => session_id.as_deref(),
        ServerMessage::PanelCancel { session_id, .. } => Some(session_id),
        _ => None,
    }
}

impl EmbeddedBrowser {
    pub fn sync(&self, session: Option<&str>, visible: bool) -> bool {
        let mut sessions = self.0.borrow_mut();
        sessions.visible = session.filter(|_| visible).map(str::to_owned);
        if let Some(id) = session {
            sessions.pages.entry(id.to_owned()).or_default();
        }
        for (id, page) in &sessions.pages {
            page.0
                .borrow()
                .native
                .hide(sessions.visible.as_ref() != Some(id));
        }
        sessions.visible.is_some()
    }

    /// Mount newly-created views, including background agents' views, without
    /// showing them. A command must not depend on the reader selecting its tab.
    pub fn prepare(&self, window: &Window) {
        let sessions = self.0.borrow();
        // A hidden page is still laid out: a zero-sized view would make
        // element lookup, scrolling and screenshots behave differently from the
        // page the reader will see, so default to the window viewport.
        let bounds = Bounds::new(Default::default(), window.viewport_size());
        for page in sessions.pages.values() {
            let mut host = page.0.borrow_mut();
            if !host.native.ready() {
                host.native.frame(bounds, window);
                host.native.hide(true);
            }
            if host.native.ready()
                && let Some(command) = host.take_restore()
            {
                host.native.command(&command.wire(RESTORE_REQUEST));
            }
        }
    }

    pub fn release(&self, session: &str) {
        let mut sessions = self.0.borrow_mut();
        if let Some(page) = sessions.pages.remove(session) {
            page.0.borrow_mut().reset();
            sessions.replies.extend(page.poll());
        }
        if sessions.visible.as_deref() == Some(session) {
            sessions.visible = None;
        }
    }

    pub fn retain_sessions(&self, known: &[String]) {
        let ended: Vec<_> = self
            .0
            .borrow()
            .pages
            .keys()
            .filter(|id| !known.contains(id))
            .cloned()
            .collect();
        for id in ended {
            self.release(&id);
        }
    }

    pub fn disconnect(&self) {
        let ids: Vec<_> = self.0.borrow().pages.keys().cloned().collect();
        for id in ids {
            self.release(&id);
        }
    }

    /// Transport identity determines the target, never the currently selected
    /// session. Unknown or missing identities cannot allocate or drive a page.
    pub fn receive<'a>(
        &self,
        message: &ServerMessage,
        known: impl Iterator<Item = &'a str>,
    ) -> Intercept {
        let request_id = match message {
            ServerMessage::PanelNavigate { request_id, .. }
            | ServerMessage::PanelToolCommand { request_id, .. }
            | ServerMessage::PanelCancel { request_id, .. } => request_id,
            _ => return Intercept::NotBrowser,
        };
        let requested = message_session(message);
        let registered = requested.is_some_and(|id| known.into_iter().any(|s| s == id));
        if let Err(denial) = super::access::check(requested, registered) {
            self.0
                .borrow_mut()
                .replies
                .push_back(failure(request_id.clone(), denial.message()));
            return Intercept::Answered;
        }
        let id = requested.expect("validated session");
        if matches!(message, ServerMessage::PanelCancel { .. }) {
            if let Some(page) = self.0.borrow().pages.get(id) {
                return page.receive(message);
            }
            return Intercept::Answered;
        }
        let page = self
            .0
            .borrow_mut()
            .pages
            .entry(id.to_owned())
            .or_default()
            .clone();
        page.receive(message)
    }

    pub fn poll(&self) -> Vec<ClientMessage> {
        let mut sessions = self.0.borrow_mut();
        let mut replies: Vec<_> = sessions.replies.drain(..).collect();
        for page in sessions.pages.values() {
            replies.extend(page.poll());
        }
        replies
    }

    pub fn location(&self, session: &str) -> BrowserLocation {
        self.0
            .borrow()
            .pages
            .get(session)
            .map(|p| p.0.borrow().location.clone())
            .unwrap_or_default()
    }

    pub fn take_locations(&self) -> Vec<(String, BrowserLocation)> {
        let sessions = self.0.borrow();
        sessions
            .pages
            .iter()
            .filter_map(|(id, page)| {
                let mut host = page.0.borrow_mut();
                std::mem::take(&mut host.location_changed)
                    .then(|| (id.clone(), host.location.clone()))
            })
            .collect()
    }

    pub fn history(&self, session: &str, forward: bool) {
        if let Some(page) = self.0.borrow().pages.get(session) {
            let host = page.0.borrow();
            if host.pending.is_none() && host.native.ready() {
                host.native.history(forward);
            }
        }
    }

    pub fn paint(&self, session: &str, url: &str, bounds: Bounds<Pixels>, window: &Window) {
        let sessions = self.0.borrow();
        // A stale canvas from the previous session must not reveal its view.
        if sessions.visible.as_deref() != Some(session) {
            return;
        }
        if let Some(page) = sessions.pages.get(session) {
            page.paint(url, bounds, window);
            page.0.borrow().native.hide(false);
        }
    }
}

impl SessionBrowser {
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    fn receive(&self, message: &ServerMessage) -> Intercept {
        let (id, session, command) = match message {
            ServerMessage::PanelCancel {
                request_id,
                session_id: _,
            } => {
                let mut host = self.0.borrow_mut();
                if host.pending.as_ref().is_some_and(|p| p.id == *request_id) {
                    host.cancel("Browser request cancelled");
                }
                return Intercept::Answered;
            }
            ServerMessage::PanelNavigate {
                request_id,
                session_id,
                url,
                ..
            } => (
                request_id,
                session_id.as_deref(),
                BrowserCommand::Navigate { url: url.clone() },
            ),
            ServerMessage::PanelToolCommand {
                request_id,
                session_id,
                action,
                selector,
                value,
                js,
            } => {
                let command = match BrowserCommand::from_panel(
                    action,
                    selector.as_deref(),
                    value.as_deref(),
                    js.as_deref(),
                ) {
                    Ok(command) => command,
                    Err(message) => {
                        let mut host = self.0.borrow_mut();
                        host.replies.push_back(failure(request_id.clone(), message));
                        return Intercept::Answered;
                    }
                };
                (request_id, session_id.as_deref(), command)
            }
            _ => return Intercept::NotBrowser,
        };
        let navigate = command.navigate_url();
        let mut host = self.0.borrow_mut();
        if host.pending.is_some() {
            host.replies.push_back(failure(
                id.clone(),
                "Browser is busy; issue commands sequentially",
            ));
            return Intercept::Answered;
        }
        if command.needs_page() && host.restore {
            host.replies.push_back(failure(id.clone(), LOST_PAGE));
            return Intercept::Answered;
        }
        #[cfg(not(target_os = "macos"))]
        {
            host.replies
                .push_back(failure(id.clone(), "Agent browser requires macOS"));
            Intercept::Answered
        }
        #[cfg(target_os = "macos")]
        {
            if let BrowserCommand::Navigate { url } = &command
                && !super::navigation::valid_address(url)
            {
                host.replies
                    .push_back(failure(id.clone(), "Invalid browser URL"));
                return Intercept::Answered;
            }
            host.pending = Some(Pending {
                id: id.clone(),
                command,
                dispatched: Dispatched::Waiting,
                deadline: Instant::now() + COMMAND_DEADLINE,
            });
            Intercept::Driving {
                session: session.expect("registry requires a session").to_owned(),
                page: navigate,
            }
        }
    }
    /// Drained on the GPUI thread. Async WebKit callbacks never enter GPUI or
    /// borrow this RefCell; they only append to the native host's result queue.
    pub fn poll(&self) -> Vec<ClientMessage> {
        let mut host = self.0.borrow_mut();
        if let Some(dispatched) = host
            .pending
            .as_ref()
            .filter(|pending| Instant::now() >= pending.deadline)
            .map(|pending| pending.dispatched)
        {
            host.cancel(timeout_message(dispatched));
        }
        let host = &mut *host;
        if let Some(pending) = host
            .pending
            .as_mut()
            .filter(|pending| pending.dispatched == Dispatched::Waiting && host.native.ready())
        {
            pending.dispatched = Dispatched::Sent;
            if let Some(screen) = pending.command.screen() {
                host.screen = screen;
            }
            let wire = pending.command.wire(&pending.id);
            host.native.command(&wire);
        }
        while let Some(reply) = host.native.poll() {
            host.deliver(reply);
        }
        host.replies.drain(..).collect()
    }
    pub fn paint(&self, url: &str, bounds: Bounds<Pixels>, window: &Window) {
        let mut host = self.0.borrow_mut();
        host.native.frame(bounds, window);
        if host.pending.is_some() || !host.native.ready() {
            return;
        }
        // The document was lost: the page comes back before anything else is
        // painted over a blank view.
        if let Some(command) = host.take_restore() {
            host.native.command(&command.wire(RESTORE_REQUEST));
            return;
        }
        if let Some(url) = host.next_load(url) {
            host.native.load(&url);
        }
    }
}

#[cfg(target_os = "macos")]
use macos::Native;
#[cfg(not(target_os = "macos"))]
#[derive(Default)]
struct Native;
#[cfg(not(target_os = "macos"))]
impl Native {
    fn ready(&self) -> bool {
        false
    }
    fn hide(&self, _: bool) {}
    fn history(&self, _: bool) {}
    fn cancel(&self) {}
    fn command(&self, _: &str) {}
    fn poll(&self) -> Option<Result<NativeReply, serde_json::Error>> {
        None
    }
    fn load(&self, _: &str) {}
    fn frame(&mut self, _: Bounds<Pixels>, _: &Window) {}
}
#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::{CStr, CString, c_char, c_void};
    unsafe extern "C" {
        fn ri_browser_create(parent: *mut c_void) -> *mut c_void;
        fn ri_browser_destroy(host: *mut c_void);
        fn ri_browser_frame(
            host: *mut c_void,
            parent: *mut c_void,
            x: f64,
            top: f64,
            width: f64,
            height: f64,
        );
        fn ri_browser_hide(host: *mut c_void, hidden: bool);
        fn ri_browser_history(host: *mut c_void, forward: bool);
        fn ri_browser_load(host: *mut c_void, address: *const c_char);
        fn ri_browser_cancel(host: *mut c_void);
        fn ri_browser_command(host: *mut c_void, json: *const c_char, script: *const c_char);
        fn ri_browser_poll(host: *mut c_void) -> *mut c_char;
        fn ri_browser_free(result: *mut c_char);
    }
    #[derive(Default)]
    pub(super) struct Native {
        pointer: *mut c_void,
    }
    impl Native {
        pub(super) fn ready(&self) -> bool {
            !self.pointer.is_null()
        }
        pub(super) fn hide(&self, hidden: bool) {
            if self.ready() {
                unsafe { ri_browser_hide(self.pointer, hidden) }
            }
        }
        pub(super) fn history(&self, forward: bool) {
            if self.ready() {
                unsafe { ri_browser_history(self.pointer, forward) }
            }
        }
        pub(super) fn cancel(&self) {
            if self.ready() {
                unsafe { ri_browser_cancel(self.pointer) }
            }
        }
        pub(super) fn load(&self, url: &str) {
            if !self.ready() {
                return;
            }
            if let Ok(url) = CString::new(url) {
                unsafe { ri_browser_load(self.pointer, url.as_ptr()) }
            }
        }
        pub(super) fn command(&self, command: &str) {
            if !self.ready() {
                return;
            }
            let json = CString::new(command).expect("JSON escapes NUL");
            let script =
                CString::new(include_str!("../../../native/browser.js")).expect("static script");
            unsafe { ri_browser_command(self.pointer, json.as_ptr(), script.as_ptr()) }
        }
        pub(super) fn poll(&self) -> Option<Result<NativeReply, serde_json::Error>> {
            if !self.ready() {
                return None;
            }
            unsafe {
                let pointer = ri_browser_poll(self.pointer);
                if pointer.is_null() {
                    return None;
                }
                let result = Some(serde_json::from_slice::<NativeReply>(
                    CStr::from_ptr(pointer).to_bytes(),
                ));
                ri_browser_free(pointer);
                result
            }
        }
        pub(super) fn frame(&mut self, bounds: Bounds<Pixels>, window: &Window) {
            // The inherent `Window::window_handle` returns a gpui handle, so ask
            // the raw-window-handle trait impl for the AppKit view instead.
            let Ok(handle) = HasWindowHandle::window_handle(window) else {
                return;
            };
            let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                return;
            };
            // SAFETY: the handle belongs to this live GPUI window. The retained
            // native controller is created, used and destroyed only on its UI thread.
            unsafe {
                let parent = handle.ns_view.as_ptr();
                if !self.ready() {
                    self.pointer = ri_browser_create(parent);
                }
                ri_browser_frame(
                    self.pointer,
                    parent,
                    f32::from(bounds.origin.x) as f64,
                    f32::from(bounds.origin.y) as f64,
                    f32::from(bounds.size.width).max(0.) as f64,
                    f32::from(bounds.size.height).max(0.) as f64,
                );
            }
        }
    }
    impl Drop for Native {
        fn drop(&mut self) {
            if self.ready() {
                unsafe { ri_browser_destroy(self.pointer) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reply shapes `native/browser.m` and `native/browser.js` send back;
    /// changing these without changing those is a bug.
    #[test]
    fn native_replies_parse_as_the_bridge_sends_them() {
        let page: NativeReply = serde_json::from_str(
            r#"{"request_id":"7","text":"hi","outer_html":"<body>hi</body>"}"#,
        )
        .unwrap();
        assert_eq!(page.text.as_deref(), Some("hi"));
        assert_eq!(page.outer_html.as_deref(), Some("<body>hi</body>"));
        assert!(page.error.is_none() && page.image.is_none());

        let screenshot: NativeReply = serde_json::from_str(
            r#"{"request_id":"7","image":{"name":"browser-7.png","mime":"image/png","data_b64":"iVBORw=="}}"#,
        )
        .unwrap();
        let image = screenshot.image.unwrap();
        assert_eq!(image.name, "browser-7.png");
        assert_eq!(image.mime, "image/png");
        assert_eq!(image.data_b64, "iVBORw==");

        let error: NativeReply =
            serde_json::from_str(r#"{"request_id":"7","error":"No element matches a"}"#).unwrap();
        assert_eq!(error.error.as_deref(), Some("No element matches a"));
        assert!(error.text.is_none());

        let location: NativeReply = serde_json::from_str(
            r#"{"event":"location","url":"https://example.com/a","can_go_back":true,"can_go_forward":false}"#,
        )
        .unwrap();
        assert_eq!(location.event.as_deref(), Some("location"));
        assert_eq!(location.url.as_deref(), Some("https://example.com/a"));
        assert!(location.can_go_back && !location.can_go_forward);
    }

    fn reply(error: Option<&str>) -> NativeReply {
        NativeReply {
            request_id: "r1".into(),
            error: error.map(str::to_owned),
            ..NativeReply::default()
        }
    }

    #[test]
    fn snapshot_command_answers_with_snapshot_even_when_empty() {
        let command = BrowserCommand::Extract { selector: None };
        match answer("r1".into(), &command, reply(None)) {
            ClientMessage::PanelSnapshot {
                request_id,
                text,
                outer_html,
                image,
            } => {
                assert_eq!(request_id, "r1");
                assert_eq!(text, None);
                assert_eq!(outer_html, None);
                assert!(image.is_none());
            }
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_command_carries_the_page_it_read() {
        let reply = NativeReply {
            text: Some("body text".into()),
            outer_html: Some("<p>hi</p>".into()),
            ..reply(None)
        };
        match answer("r2".into(), &BrowserCommand::Screenshot, reply) {
            ClientMessage::PanelSnapshot {
                request_id,
                text,
                outer_html,
                ..
            } => {
                assert_eq!(request_id, "r2");
                assert_eq!(text.as_deref(), Some("body text"));
                assert_eq!(outer_html.as_deref(), Some("<p>hi</p>"));
            }
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    #[test]
    fn bare_command_acknowledges() {
        let command = BrowserCommand::Navigate {
            url: "https://example.com/".into(),
        };
        match answer("r3".into(), &command, reply(None)) {
            ClientMessage::PanelActionAck {
                request_id,
                ok,
                error,
            } => {
                assert_eq!(request_id, "r3");
                assert!(ok);
                assert_eq!(error, None);
            }
            other => panic!("expected an ack, got {other:?}"),
        }
    }

    #[test]
    fn native_error_fails_even_a_snapshot_command() {
        match answer(
            "r4".into(),
            &BrowserCommand::Screenshot,
            reply(Some("no webview")),
        ) {
            ClientMessage::PanelActionAck {
                request_id,
                ok,
                error,
            } => {
                assert_eq!(request_id, "r4");
                assert!(!ok);
                assert_eq!(error.as_deref(), Some("no webview"));
            }
            other => panic!("expected a failure ack, got {other:?}"),
        }
    }

    fn agent_navigate(session: Option<&str>) -> ServerMessage {
        ServerMessage::PanelNavigate {
            request_id: "r1".into(),
            session_id: session.map(str::to_owned),
            url: "https://example.com/".into(),
            title: "Agent browser".into(),
        }
    }

    #[cfg(target_os = "macos")]
    fn page_command(request: &str, session: &str) -> ServerMessage {
        ServerMessage::PanelToolCommand {
            request_id: request.into(),
            session_id: Some(session.into()),
            action: ri_sdk::protocol::PanelActionKind::Extract,
            selector: None,
            value: None,
            js: None,
        }
    }

    fn cancel(request: &str, session: &str) -> ServerMessage {
        ServerMessage::PanelCancel {
            request_id: request.into(),
            session_id: session.into(),
        }
    }

    /// The one reply a refused command leaves for the server, so a refusal is
    /// never mistaken for a timeout or a silently dropped request.
    fn refusal(host: &EmbeddedBrowser) -> String {
        match host.poll().as_slice() {
            [
                ClientMessage::PanelActionAck {
                    ok: false,
                    error: Some(error),
                    ..
                },
            ] => error.clone(),
            other => panic!("expected exactly one refusal, got {other:?}"),
        }
    }

    #[cfg(target_os = "macos")]
    fn page(host: &EmbeddedBrowser, session: &str) -> SessionBrowser {
        host.0
            .borrow()
            .pages
            .get(session)
            .expect("a page for the session")
            .clone()
    }

    #[cfg(target_os = "macos")]
    fn pending(host: &EmbeddedBrowser, session: &str) -> bool {
        page(host, session).0.borrow().pending.is_some()
    }

    /// A command that never reached the screen names that, instead of spending
    /// the whole budget first; one that ran only reports the time it used.
    #[test]
    fn a_deadline_says_whether_the_command_ever_started() {
        assert_eq!(
            timeout_message(Dispatched::Sent),
            "Browser operation timed out"
        );
        assert_eq!(
            timeout_message(Dispatched::Waiting),
            "The browser view never appeared, so the command did not run; the desktop app did not paint its Browser panel"
        );
    }

    /// The desktop has to answer before the server stops listening, or its reply
    /// is written to nobody and the agent sees a bare silence.
    #[test]
    fn the_desktop_deadline_fires_while_the_server_is_still_listening() {
        assert!(COMMAND_DEADLINE < Duration::from_secs(30));
    }

    /// No consent stands between the agent and the page: the first command for
    /// a known session is accepted, and it is what opens the panel.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_command_for_a_known_session_is_accepted_and_asks_for_the_pane() {
        let host = EmbeddedBrowser::default();
        assert_eq!(
            host.receive(&agent_navigate(Some("s")), ["s"].into_iter()),
            Intercept::Driving {
                session: "s".into(),
                page: Some("https://example.com/".into()),
            }
        );
        assert!(
            host.poll().is_empty(),
            "an accepted command is not answered yet"
        );
    }

    /// The caller opens the panel for the command it just accepted, and that
    /// paint finds the page already holding it. Mounting must not cancel the
    /// very command that opened it.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_paint_that_opens_the_panel_keeps_the_command_it_was_opened_for() {
        let host = EmbeddedBrowser::default();
        host.receive(&agent_navigate(Some("s")), ["s"].into_iter());
        assert!(host.sync(Some("s"), true), "the visible pane composites");
        assert!(
            host.poll().is_empty(),
            "mounting the panel must not cancel its own command"
        );
        assert!(pending(&host, "s"));
    }

    /// Switching to another conversation hides this view; it does not reset it.
    /// The page and the command in flight stay for the session that owns them,
    /// and coming back composites the same page again.
    #[cfg(target_os = "macos")]
    #[test]
    fn looking_at_another_session_hides_the_page_without_losing_it() {
        let host = EmbeddedBrowser::default();
        host.receive(&agent_navigate(Some("s")), ["s"].into_iter());
        host.sync(Some("s"), true);
        assert!(host.sync(Some("t"), true), "t gets its own blank page");
        assert!(host.poll().is_empty(), "the command was not cancelled");
        assert!(pending(&host, "s"), "its page kept the command");
        assert!(host.sync(Some("s"), true), "back on its own pane");
    }

    /// The whole point: a background agent drives its own page while the reader
    /// looks at another conversation. The visible session neither owns nor
    /// blocks that page.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_background_session_is_driven_without_taking_the_visible_pane() {
        let host = EmbeddedBrowser::default();
        host.sync(Some("reader"), true);
        assert_eq!(
            host.receive(
                &agent_navigate(Some("agent")),
                ["reader", "agent"].into_iter()
            ),
            Intercept::Driving {
                session: "agent".into(),
                page: Some("https://example.com/".into()),
            }
        );
        host.sync(Some("reader"), true);
        assert!(pending(&host, "agent"), "the reader's repaint cancelled it");
        assert!(!pending(&host, "reader"));
        assert!(host.poll().is_empty());
    }

    /// Two sessions run at once: each has its own command in flight, and
    /// neither is told the other is busy.
    #[cfg(target_os = "macos")]
    #[test]
    fn two_sessions_hold_independent_commands() {
        let host = EmbeddedBrowser::default();
        let known = ["a", "b"];
        assert!(matches!(
            host.receive(&agent_navigate(Some("a")), known.into_iter()),
            Intercept::Driving { .. }
        ));
        assert!(matches!(
            host.receive(&page_command("r2", "b"), known.into_iter()),
            Intercept::Driving { page: None, .. }
        ));
        assert!(pending(&host, "a") && pending(&host, "b"));
        assert!(host.poll().is_empty());
    }

    /// A page command moves nothing, but it still needs that session's page.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_page_command_asks_for_the_pane_without_moving_it() {
        let host = EmbeddedBrowser::default();
        assert_eq!(
            host.receive(&page_command("r1", "s"), ["s"].into_iter()),
            Intercept::Driving {
                session: "s".into(),
                page: None
            }
        );
    }

    /// Identity is checked against sessions this connection knows. A stale or
    /// invented one is refused, and it allocates nothing.
    #[test]
    fn an_unknown_session_is_refused_and_allocates_no_page() {
        let host = EmbeddedBrowser::default();
        assert_eq!(
            host.receive(&agent_navigate(Some("gone")), ["a"].into_iter()),
            Intercept::Answered
        );
        assert_eq!(
            refusal(&host),
            super::super::access::Denial::UnknownSession.message()
        );
        assert!(host.0.borrow().pages.is_empty());
    }

    /// Where the native page cannot exist the command is still answered, not
    /// dropped, so the agent is told why nothing happened.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_known_session_is_told_the_native_page_needs_macos() {
        let host = EmbeddedBrowser::default();
        assert_eq!(
            host.receive(&agent_navigate(Some("s")), ["s"].into_iter()),
            Intercept::Answered
        );
        assert_eq!(refusal(&host), "Agent browser requires macOS");
    }

    #[test]
    fn a_message_without_a_session_is_refused() {
        let host = EmbeddedBrowser::default();
        assert_eq!(
            host.receive(&agent_navigate(None), ["s"].into_iter()),
            Intercept::Answered
        );
        assert_eq!(
            refusal(&host),
            super::super::access::Denial::MissingSession.message()
        );
        assert!(host.0.borrow().pages.is_empty());
    }

    /// Cancelling one conversation's command must not answer another's.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_cancel_only_cancels_its_own_sessions_command() {
        let host = EmbeddedBrowser::default();
        let known = ["a", "b"];
        host.receive(&agent_navigate(Some("a")), known.into_iter());
        host.receive(&page_command("r2", "b"), known.into_iter());
        assert_eq!(
            host.receive(&cancel("r2", "b"), known.into_iter()),
            Intercept::Answered
        );
        assert!(!pending(&host, "b"), "its command was answered");
        assert!(pending(&host, "a"), "the other session still runs");
        match host.poll().as_slice() {
            [
                ClientMessage::PanelActionAck {
                    request_id,
                    ok: false,
                    ..
                },
            ] => assert_eq!(request_id, "r2"),
            other => panic!("expected exactly b's refusal, got {other:?}"),
        }
    }

    /// A command for a session the list dropped leaves no view behind.
    #[cfg(target_os = "macos")]
    #[test]
    fn releasing_one_session_keeps_the_other_page() {
        let host = EmbeddedBrowser::default();
        let known = ["a", "b"];
        host.receive(&agent_navigate(Some("a")), known.into_iter());
        host.receive(&page_command("r2", "b"), known.into_iter());
        host.release("a");
        assert!(!host.0.borrow().pages.contains_key("a"));
        assert!(pending(&host, "b"));
        host.retain_sessions(&["b".to_owned()]);
        assert_eq!(host.0.borrow().pages.len(), 1);
    }

    /// Back/forward availability and the address are per page, and a location
    /// event never consumes the command that is in flight.
    #[cfg(target_os = "macos")]
    #[test]
    fn webkit_location_events_are_tracked_per_session() {
        let host = EmbeddedBrowser::default();
        host.receive(&agent_navigate(Some("a")), ["a", "b"].into_iter());
        let a = page(&host, "a");
        a.0.borrow_mut().deliver(Ok(NativeReply {
            event: Some("location".into()),
            url: Some("https://example.com/next".into()),
            can_go_back: true,
            ..NativeReply::default()
        }));
        assert!(pending(&host, "a"), "location is not the command's answer");
        assert_eq!(
            host.location("a"),
            BrowserLocation {
                url: "https://example.com/next".into(),
                can_go_back: true,
                can_go_forward: false,
            }
        );
        assert_eq!(host.location("b"), BrowserLocation::default());
        let changed = host.take_locations();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].0, "a");
        assert!(host.take_locations().is_empty(), "drained once");
    }

    #[cfg(target_os = "macos")]
    fn rendered(host: &EmbeddedBrowser, html: &str) -> Intercept {
        host.receive(
            &ServerMessage::PanelToolCommand {
                request_id: "r1".into(),
                session_id: Some("s".into()),
                action: ri_sdk::protocol::PanelActionKind::RenderHtml,
                selector: None,
                value: Some(html.into()),
                js: None,
            },
            ["s"].into_iter(),
        )
    }

    /// The document a preview lives in can go away without the app asking, and
    /// the address bar still says `about:blank` afterwards. Repainting must not
    /// read that as "show the blank page" and paint over the preview.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_repaint_never_loads_over_a_preview() {
        let host = EmbeddedBrowser::default();
        assert_eq!(
            rendered(&host, "<h1>Mock</h1>"),
            Intercept::Driving {
                session: "s".into(),
                page: Some("about:blank".into()),
            }
        );
        let page = page(&host, "s");
        let mut host_state = page.0.borrow_mut();
        host_state.screen = Screen::Preview("<h1>Mock</h1>".into());
        for url in [
            "about:blank",
            "https://example.com/",
            "http://localhost:3000",
        ] {
            assert_eq!(
                host_state.next_load(url),
                None,
                "{url} painted over a preview"
            );
        }
        assert_eq!(
            host_state.screen,
            Screen::Preview("<h1>Mock</h1>".into()),
            "the preview is still what is on screen"
        );
    }

    /// WebKit can lose the document in one page; the others are untouched.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_lost_page_is_restored_from_what_it_was_showing() {
        let host = EmbeddedBrowser::default();
        let known = ["a", "b"];
        host.receive(&agent_navigate(Some("a")), known.into_iter());
        host.receive(&agent_navigate(Some("b")), known.into_iter());
        let a = page(&host, "a");
        {
            let mut state = a.0.borrow_mut();
            state.screen = Screen::Address("https://example.com/".into());
            state.deliver(Ok(NativeReply {
                event: Some(LOST_EVENT.into()),
                ..NativeReply::default()
            }));
            assert!(state.restore, "the loss is recorded");
            assert_eq!(
                state.take_restore(),
                Some(BrowserCommand::Navigate {
                    url: "https://example.com/".into()
                })
            );
            assert_eq!(state.take_restore(), None, "restored once, not in a loop");
        }
        assert!(!page(&host, "b").0.borrow().restore);
    }

    /// A navigation is restored by navigating again, and nothing is restored on
    /// a blank screen.
    #[test]
    fn an_address_is_restored_by_navigating_again() {
        let mut host = Host {
            screen: Screen::Address("https://example.com/".into()),
            restore: true,
            ..Host::default()
        };
        assert_eq!(
            host.take_restore(),
            Some(BrowserCommand::Navigate {
                url: "https://example.com/".into()
            })
        );
        host.screen = Screen::Empty;
        host.restore = true;
        assert_eq!(
            host.take_restore(),
            None,
            "nothing to restore on a blank screen"
        );
    }

    /// A page command aimed at a lost page answers with the reason. WebKit's
    /// own answer is "A JavaScript exception occurred", which says nothing
    /// about what to do next.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_page_command_for_a_lost_page_says_what_happened() {
        let host = EmbeddedBrowser::default();
        host.sync(Some("s"), true);
        page(&host, "s").0.borrow_mut().restore = true;
        assert_eq!(
            host.receive(&page_command("r1", "s"), ["s"].into_iter()),
            Intercept::Answered
        );
        assert_eq!(refusal(&host), LOST_PAGE);
    }
}
