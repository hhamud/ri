//! One typed operation on the embedded page, and its wire form.
//!
//! The server speaks `ServerMessage`s with typed fields; the native side speaks
//! JSON (`native/browser.m` and `native/browser.js` read `action`/`selector`/…
//! keys). This is the single place the two meet, so nothing in between has to
//! index untyped keys to find out what it is holding.
use ri_sdk::protocol::PanelActionKind;
use serde::Serialize;

/// A browser operation, complete enough that the bridge can serialize it.
/// `request_id` is not part of the command; it is added by [`Self::wire`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum BrowserCommand {
    #[serde(rename = "render_html")]
    RenderHtml {
        value: String,
    },
    Navigate {
        url: String,
    },
    Click {
        selector: String,
    },
    Fill {
        selector: String,
        value: String,
    },
    Extract {
        /// `None` extracts `document.body`.
        #[serde(skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
    },
    Eval {
        js: String,
    },
    Screenshot,
}

/// What the native view is showing.
///
/// A rendered preview cannot be expressed as an address: loading
/// `about:blank` puts a blank document where the preview was, and the HTML is
/// the only thing that can render it again. Keeping the two apart is what lets
/// a repaint refuse to paint over a preview, and lets the host put the page
/// back when WebKit loses it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    /// No document of this app's making is on screen.
    #[default]
    Empty,
    Address(String),
    Preview(String),
}

impl Screen {
    /// The address a repaint may compare against, if this screen has one. A
    /// preview does not: no URL loads it, so nothing may be navigated "back".
    pub fn address(&self) -> Option<&str> {
        match self {
            Self::Address(url) => Some(url),
            _ => None,
        }
    }
    /// The command that puts this screen back after the document is gone.
    pub fn restore(&self) -> Option<BrowserCommand> {
        match self {
            Self::Empty => None,
            Self::Address(url) => Some(BrowserCommand::Navigate { url: url.clone() }),
            Self::Preview(html) => Some(BrowserCommand::RenderHtml {
                value: html.clone(),
            }),
        }
    }
}

impl BrowserCommand {
    /// Build from a `PanelToolCommand`'s action and its optional arguments.
    /// The server validates these first; this only re-checks what this host
    /// cannot do without.
    pub fn from_panel(
        action: &PanelActionKind,
        selector: Option<&str>,
        value: Option<&str>,
        js: Option<&str>,
    ) -> Result<Self, &'static str> {
        Ok(match action {
            PanelActionKind::RenderHtml => {
                let value = value.ok_or("value is required")?;
                if value.len() > 512 * 1024 || value.contains('\0') {
                    return Err("HTML is too large or contains NUL");
                }
                Self::RenderHtml {
                    value: value.to_owned(),
                }
            }
            PanelActionKind::Click => Self::Click {
                selector: selector.ok_or("selector is required")?.to_owned(),
            },
            PanelActionKind::Fill => Self::Fill {
                selector: selector.ok_or("selector is required")?.to_owned(),
                value: value.ok_or("value is required")?.to_owned(),
            },
            PanelActionKind::Extract => Self::Extract {
                selector: selector.map(str::to_owned),
            },
            PanelActionKind::Eval => Self::Eval {
                js: js.ok_or("js is required")?.to_owned(),
            },
            PanelActionKind::Screenshot => Self::Screenshot,
        })
    }
    /// The page this command leaves open, if it navigates at all.
    pub fn navigate_url(&self) -> Option<String> {
        match self {
            Self::Navigate { url } => Some(url.clone()),
            Self::RenderHtml { .. } => Some("about:blank".into()),
            _ => None,
        }
    }
    /// What this command leaves on screen, if it changes it at all. A preview
    /// is not a page at `about:blank`: it has no address, and only the HTML it
    /// was rendered from can put it back after WebKit drops the document.
    pub fn screen(&self) -> Option<Screen> {
        match self {
            Self::Navigate { url } => Some(Screen::Address(url.clone())),
            Self::RenderHtml { value } => Some(Screen::Preview(value.clone())),
            _ => None,
        }
    }
    /// Whether this command reads or acts on a page rather than putting one
    /// there. Without a page it has nothing to work on, and WebKit would answer
    /// with a bare "a JavaScript exception occurred" instead of a reason.
    pub fn needs_page(&self) -> bool {
        !matches!(self, Self::Navigate { .. } | Self::RenderHtml { .. })
    }
    /// Whether the native reply carries page data (text/HTML/image) rather
    /// than a bare acknowledgement.
    pub fn returns_snapshot(&self) -> bool {
        match self {
            Self::Extract { .. } | Self::Eval { .. } | Self::Screenshot => true,
            Self::Navigate { .. }
            | Self::RenderHtml { .. }
            | Self::Click { .. }
            | Self::Fill { .. } => false,
        }
    }
    /// The JSON `native/browser.m` and `native/browser.js` parse, carrying the
    /// request id the bridge echoes back on its reply.
    pub fn wire(&self, request_id: &str) -> String {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(flatten)]
            command: &'a BrowserCommand,
            request_id: &'a str,
        }
        serde_json::to_string(&Wire {
            command: self,
            request_id,
        })
        .expect("browser commands serialize")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every() -> Vec<BrowserCommand> {
        vec![
            BrowserCommand::Navigate {
                url: "https://example.com".into(),
            },
            BrowserCommand::Click {
                selector: "a".into(),
            },
            BrowserCommand::Fill {
                selector: "input".into(),
                value: String::new(),
            },
            BrowserCommand::Extract { selector: None },
            BrowserCommand::Extract {
                selector: Some("main".into()),
            },
            BrowserCommand::Eval { js: "1+1".into() },
            BrowserCommand::Screenshot,
        ]
    }

    #[test]
    fn html_preview_wire_and_bounds() {
        let command = BrowserCommand::from_panel(
            &PanelActionKind::RenderHtml,
            None,
            Some("<h1>Mock</h1>"),
            None,
        )
        .unwrap();
        assert_eq!(command.navigate_url().as_deref(), Some("about:blank"));
        assert!(!command.returns_snapshot());
        #[derive(serde::Deserialize)]
        struct PreviewWire {
            action: String,
            value: String,
        }
        let wire: PreviewWire = serde_json::from_str(&command.wire("preview")).unwrap();
        assert_eq!(wire.action, "render_html");
        assert_eq!(wire.value, "<h1>Mock</h1>");
        assert!(
            BrowserCommand::from_panel(&PanelActionKind::RenderHtml, None, None, None).is_err()
        );
        for html in ["x".repeat(512 * 1024 + 1), "bad\0html".into()] {
            assert!(
                BrowserCommand::from_panel(&PanelActionKind::RenderHtml, None, Some(&html), None)
                    .is_err()
            );
        }
    }

    #[test]
    fn only_navigate_moves_the_page() {
        for command in every() {
            let expected = matches!(command, BrowserCommand::Navigate { .. })
                .then(|| "https://example.com".to_owned());
            assert_eq!(command.navigate_url(), expected, "{command:?}");
        }
    }

    #[test]
    fn page_data_commands_want_a_snapshot_reply() {
        for command in every() {
            let expected = matches!(
                command,
                BrowserCommand::Extract { .. }
                    | BrowserCommand::Eval { .. }
                    | BrowserCommand::Screenshot
            );
            assert_eq!(command.returns_snapshot(), expected, "{command:?}");
        }
    }

    /// These literals are the contract with `native/browser.m` and
    /// `native/browser.js`; changing them without changing those is a bug.
    #[test]
    fn wire_form_matches_the_native_bridge() {
        let wire = |command: BrowserCommand| command.wire("7");
        assert_eq!(
            wire(BrowserCommand::Navigate {
                url: "https://example.com".into()
            }),
            r#"{"action":"navigate","url":"https://example.com","request_id":"7"}"#
        );
        assert_eq!(
            wire(BrowserCommand::Click {
                selector: "a".into()
            }),
            r#"{"action":"click","selector":"a","request_id":"7"}"#
        );
        assert_eq!(
            wire(BrowserCommand::Fill {
                selector: "input".into(),
                value: String::new()
            }),
            r#"{"action":"fill","selector":"input","value":"","request_id":"7"}"#
        );
        assert_eq!(
            wire(BrowserCommand::Extract { selector: None }),
            r#"{"action":"extract","request_id":"7"}"#
        );
        assert_eq!(
            wire(BrowserCommand::Eval { js: "1+1".into() }),
            r#"{"action":"eval","js":"1+1","request_id":"7"}"#
        );
        assert_eq!(
            wire(BrowserCommand::Screenshot),
            r#"{"action":"screenshot","request_id":"7"}"#
        );
    }

    #[test]
    fn panel_actions_map_to_commands() {
        let panel = |action, selector: Option<&str>, value: Option<&str>, js: Option<&str>| {
            BrowserCommand::from_panel(&action, selector, value, js)
        };
        assert_eq!(
            panel(PanelActionKind::Click, Some("a"), None, None).unwrap(),
            BrowserCommand::Click {
                selector: "a".into()
            }
        );
        assert_eq!(
            panel(PanelActionKind::Fill, Some("input"), Some(""), None).unwrap(),
            BrowserCommand::Fill {
                selector: "input".into(),
                value: String::new()
            }
        );
        assert_eq!(
            panel(PanelActionKind::Extract, Some("main"), None, None).unwrap(),
            BrowserCommand::Extract {
                selector: Some("main".into())
            }
        );
        assert_eq!(
            panel(PanelActionKind::Eval, None, None, Some("1+1")).unwrap(),
            BrowserCommand::Eval { js: "1+1".into() }
        );
        assert_eq!(
            panel(PanelActionKind::Screenshot, None, None, None).unwrap(),
            BrowserCommand::Screenshot
        );
    }

    #[test]
    fn panel_actions_missing_arguments_are_rejected() {
        let panel = |action, selector: Option<&str>, value: Option<&str>, js: Option<&str>| {
            BrowserCommand::from_panel(&action, selector, value, js)
        };
        assert_eq!(
            panel(PanelActionKind::Click, None, None, None),
            Err("selector is required")
        );
        assert_eq!(
            panel(PanelActionKind::Fill, Some("input"), None, None),
            Err("value is required")
        );
        assert_eq!(
            panel(PanelActionKind::Eval, None, None, None),
            Err("js is required")
        );
    }

    /// A preview is the page, and it has no address to reload: the command that
    /// made it is the only thing that can put it back.
    #[test]
    fn a_screen_restores_the_command_that_made_it() {
        let preview = BrowserCommand::RenderHtml {
            value: "<h1>Mock</h1>".into(),
        };
        assert_eq!(
            preview.screen(),
            Some(Screen::Preview("<h1>Mock</h1>".into()))
        );
        assert_eq!(
            preview.screen().unwrap().restore(),
            Some(BrowserCommand::RenderHtml {
                value: "<h1>Mock</h1>".into()
            })
        );
        assert_eq!(preview.screen().unwrap().address(), None);
        let navigate = BrowserCommand::Navigate {
            url: "https://example.com/".into(),
        };
        assert_eq!(
            navigate.screen(),
            Some(Screen::Address("https://example.com/".into()))
        );
        assert_eq!(Screen::Empty.restore(), None);
        assert_eq!(
            BrowserCommand::Extract { selector: None }.screen(),
            None,
            "reading a page does not change it"
        );
    }

    /// Only the commands that put a page there may run without one.
    #[test]
    fn only_page_commands_need_a_page() {
        for command in every() {
            let puts_a_page = matches!(
                &command,
                BrowserCommand::Navigate { .. } | BrowserCommand::RenderHtml { .. }
            );
            assert_eq!(command.needs_page(), !puts_a_page, "{command:?}");
        }
    }
}
