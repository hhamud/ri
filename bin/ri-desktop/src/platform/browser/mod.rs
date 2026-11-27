//! Native page embedding, explicit external launch, and the future automation contract.

pub mod access;
pub mod command;
pub mod embedded;
pub mod navigation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    Safari,
    Firefox,
    Chrome,
    Unknown,
}

impl BrowserKind {
    pub fn detect() -> Self {
        if cfg!(target_os = "macos") {
            BrowserKind::Safari
        } else {
            BrowserKind::Unknown
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BrowserKind::Safari => "safari",
            BrowserKind::Firefox => "firefox",
            BrowserKind::Chrome => "chrome",
            BrowserKind::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BrowserCommandResult {
    pub ok: bool,
    pub error: Option<String>,
    pub text: Option<String>,
    pub outer_html: Option<String>,
}

/// Host for an embedded page. The production implementation is not yet wired;
/// callers must treat `Unsupported` as unfinished migration work, not as a
/// successful native HTML renderer.
pub trait BrowserHost {
    fn navigate(&mut self, url: &str, title: &str) -> BrowserCommandResult;
    fn click(&mut self, selector: &str) -> BrowserCommandResult;
    fn fill(&mut self, selector: &str, value: &str) -> BrowserCommandResult;
    fn extract(&mut self, selector: Option<&str>) -> BrowserCommandResult;
    fn eval(&mut self, js: &str) -> BrowserCommandResult;
    fn screenshot(&mut self) -> BrowserCommandResult;
}

#[derive(Debug, Default)]
pub struct UnsupportedEmbeddedBrowser;

impl BrowserHost for UnsupportedEmbeddedBrowser {
    fn navigate(&mut self, url: &str, _title: &str) -> BrowserCommandResult {
        match open_external(url) {
            Ok(()) => BrowserCommandResult {
                ok: true,
                error: Some("embedded browser unfinished; opened system browser".into()),
                text: None,
                outer_html: None,
            },
            Err(e) => BrowserCommandResult {
                ok: false,
                error: Some(e.to_string()),
                text: None,
                outer_html: None,
            },
        }
    }

    fn click(&mut self, _selector: &str) -> BrowserCommandResult {
        unsupported("click")
    }
    fn fill(&mut self, _selector: &str, _value: &str) -> BrowserCommandResult {
        unsupported("fill")
    }
    fn extract(&mut self, _selector: Option<&str>) -> BrowserCommandResult {
        unsupported("extract")
    }
    fn eval(&mut self, _js: &str) -> BrowserCommandResult {
        unsupported("eval")
    }
    fn screenshot(&mut self) -> BrowserCommandResult {
        unsupported("screenshot")
    }
}

fn unsupported(op: &str) -> BrowserCommandResult {
    BrowserCommandResult {
        ok: false,
        error: Some(format!(
            "embedded browser {op} is unfinished migration work (no CEF/WKWebView host yet)"
        )),
        text: None,
        outer_html: None,
    }
}

pub fn open_external(url: &str) -> anyhow::Result<()> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        anyhow::bail!("only http:// and https:// URLs are allowed");
    }
    open::that(url)?;
    Ok(())
}

/// Bring this process forward after the browser redirects back.
pub fn focus_app() {
    #[cfg(target_os = "macos")]
    {
        dispatch2::DispatchQueue::main().exec_async(|| {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return;
            };
            #[allow(deprecated)]
            objc2_app_kit::NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        });
    }
}
