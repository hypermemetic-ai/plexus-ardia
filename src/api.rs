use crate::wire::{Fault, Result, decode, verify_tab};
use serde::Deserialize;
use serde_json::Value;

browser_activation! {
    /// Inspect and control the host's dedicated Ardia browser.
    pub mod ardia {
        use super::{Fault, decode, verify_tab};
        use crate::{Browser, page::Page, profiles::Profiles, tabs::Tabs, validate, wire};
        use futures::Stream;
        use serde_json::json;
        use std::time::Duration;

        pub struct Ardia {
            pub(crate) browser: Browser,
            pub(crate) tabs: Tabs,
            pub(crate) profiles: Profiles,
            pub(crate) page: Page,
        }

        pub struct BrowserStatus {
            pub version: String,
            pub protocol: u32,
            pub started: bool,
            pub windows: u32,
            pub profiles: u32,
            pub tabs: u32,
            pub live_tabs: u32,
            pub active_tab: Option<String>,
        }

        pub enum Outcome {
            Done,
            Cancelled,
            Timeout,
            Closed,
        }

        pub struct HandoffResult {
            pub tab: String,
            pub outcome: Outcome,
            pub waited_ms: u64,
            pub url: Option<String>,
            pub title: Option<String>,
        }

        pub enum EventKind {
            Opened,
            Navigated,
            Closed,
        }

        pub struct TabEvent {
            pub kind: EventKind,
            pub time_ms: u64,
            pub tab: String,
            pub window: Option<String>,
            pub profile: Option<String>,
            pub url: Option<String>,
            pub title: Option<String>,
        }

        roles! {
            groups read, act;
            ardia_reader = read;
            ardia_operator = ardia_reader + act;
        }

        impl Ardia {
            /// Inspect, open and close tabs.
            #[child]
            pub fn tabs(&self) -> &Tabs {
                &self.tabs
            }

            /// Read and operate an individual tab.
            #[child]
            pub fn page(&self) -> &Page {
                &self.page
            }

            /// Inspect profiles inside the assigned data directory.
            #[child]
            pub fn profiles(&self) -> &Profiles {
                &self.profiles
            }

            /// Check connectivity and browser counts. Discovery alone never starts Ardia.
            #[group(read)]
            pub async fn status(&self) -> Result<BrowserStatus, Problem> {
                let s: super::Status = decode(self.browser.call("status", json!({})).await?)?;
                Ok(BrowserStatus {
                    version: s.version,
                    protocol: wire::PROTOCOL,
                    started: s.started && !s.shutting_down,
                    windows: s.windows,
                    profiles: s.profiles,
                    tabs: s.tabs,
                    live_tabs: s.live_tabs,
                    active_tab: s.active_tab,
                })
            }

            /// Stream opened, navigated and closed tabs. Optionally select one tab or stop after a positive number of events.
            #[group(read)]
            pub async fn events(
                &self,
                tab: Option<String>,
                limit: Option<u32>,
            ) -> Result<impl Stream<Item = Result<TabEvent, Problem>> + Send + 'static, Problem>
            {
                if let Some(id) = &tab {
                    validate::tab_id(id)?;
                }
                if limit == Some(0) {
                    return Err(Fault::Invalid("Limit must be positive.").into());
                }
                let mut connection = self.browser.subscribe().await?;
                Ok(async_stream::try_stream! {
                    let mut left = limit;
                    loop {
                        let event = super::event(connection.frame().await?)?;
                        if tab.as_ref().is_some_and(|id| *id != event.tab) { continue; }
                        yield event;
                        if let Some(n) = &mut left {
                            *n -= 1;
                            if *n == 0 { break; }
                        }
                    }
                })
            }

            /// Ask a person to take over this tab for 1 to 600 seconds (default 300). Focus defaults to true.
            #[group(act)]
            pub async fn handoff(
                &self,
                tab: String,
                reason: String,
                seconds: Option<u32>,
                focus: Option<bool>,
            ) -> Result<HandoffResult, Problem> {
                validate::tab_id(&tab)?;
                let seconds = seconds.unwrap_or(300);
                if !(1..=600).contains(&seconds)
                    || reason.trim().is_empty()
                    || reason.chars().count() > 200
                    || reason.chars().any(char::is_control)
                {
                    return Err(Fault::Invalid(
                        "Use 1 to 600 seconds and one line of 1 to 200 characters.",
                    )
                    .into());
                }
                let reply = self.browser.call_for("tabs.handoff", json!({
                    "tab":tab, "reason":reason, "seconds":seconds, "focus":focus.unwrap_or(true)
                }), Duration::from_secs(u64::from(seconds) + 8)).await?;
                verify_tab(&reply, &tab)?;
                let result: super::Handoff = decode(reply)?;
                Ok(HandoffResult {
                    tab,
                    outcome: result.outcome,
                    waited_ms: validate::exact_integer(result.waited_ms)?,
                    url: result.url,
                    title: result.title,
                })
            }
        }
    }
}

impl ardia::Ardia {
    pub fn new(browser: crate::Browser) -> Self {
        Self {
            tabs: tabs::Tabs(browser.clone()),
            profiles: profiles::Profiles(browser.clone()),
            page: crate::page::Page(browser.clone()),
            browser,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    version: String,
    started: bool,
    shutting_down: bool,
    windows: u32,
    profiles: u32,
    tabs: u32,
    live_tabs: u32,
    active_tab: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Handoff {
    outcome: ardia::Outcome,
    waited_ms: f64,
    url: Option<String>,
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventData {
    tab_id: String,
    window_id: Option<String>,
    profile: Option<String>,
    url: Option<String>,
    title: Option<String>,
}

fn event(mut value: Value) -> Result<ardia::TabEvent> {
    let kind = match value["event"].as_str() {
        Some("tab.opened") => ardia::EventKind::Opened,
        Some("tab.closed") => ardia::EventKind::Closed,
        Some("tab.navigated") => ardia::EventKind::Navigated,
        _ => return Err(Fault::Malformed),
    };
    let data: EventData = decode(value["data"].take())?;
    Ok(ardia::TabEvent {
        kind,
        time_ms: value["time"].as_u64().ok_or(Fault::Malformed)?,
        tab: data.tab_id,
        window: data.window_id,
        profile: data.profile,
        url: data.url,
        title: data.title,
    })
}

browser_activation! {
    /// Inspect profiles in this browser.
    pub mod profiles {
        use crate::{Browser, wire::decode};
        use serde_json::json;

        pub struct Profiles(pub(crate) Browser);

        pub struct Profile {
            pub id: String,
            pub name: String,
            pub default: bool,
        }

        roles! { groups read; ardia_reader = read; ardia_operator = ardia_reader; }

        impl Profiles {
            /// List profile ids, names and default flags.
            #[group(read)]
            pub async fn list(&self) -> Result<Vec<Profile>, Problem> {
                Ok(decode(self.0.call("profiles.list", json!({})).await?)?)
            }
        }
    }
}

browser_activation! {
    /// Manage tabs in the assigned Ardia browser.
    pub mod tabs {
        use crate::{
            Browser, validate,
            wire::{Fault, decode},
        };
        use serde_json::json;

        pub struct Tabs(pub(crate) Browser);

        pub struct Tab {
            pub id: String,
            pub window: String,
            pub profile: String,
            pub title: String,
            pub url: String,
            pub active: bool,
            pub loading: bool,
            pub page: String,
        }

        pub struct Opened {
            pub tab: String,
            pub window: String,
        }

        roles! {
            groups read, act;
            ardia_reader = read;
            ardia_operator = ardia_reader + act;
        }

        impl Tabs {
            /// List tabs, optionally within one profile.
            #[group(read)]
            pub async fn list(&self, profile: Option<String>) -> Result<Vec<Tab>, Problem> {
                let mut params = json!({});
                if let Some(id) = profile {
                    if id.trim().is_empty() || id.len() > 256 {
                        return Err(Fault::Invalid("Use a profile id from profiles list.").into());
                    }
                    params["profile"] = json!(id);
                }
                Ok(decode(self.0.call("tabs.list", params).await?)?)
            }

            /// Open an HTTP(S) URL in the background. The tab may still be loading when its id arrives.
            #[group(act)]
            pub async fn open(&self, url: String) -> Result<Opened, Problem> {
                let url = validate::web_url(&url)?;
                Ok(decode(
                    self.0
                        .call("new_tab", json!({"url":url, "background":true}))
                        .await?,
                )?)
            }

            /// Close one tab. A confirmation prompt is returned as a failure.
            #[group(act)]
            pub async fn close(&self, tab: String) -> Result<(), Problem> {
                validate::tab_id(&tab)?;
                let result = self.0.call("close_tab", json!({"tab":tab})).await?;
                if result["closed"] == tab {
                    return Ok(());
                }
                if result["closed"] == false && result["asking"] == true {
                    return Err(Fault::ConfirmationRequired.into());
                }
                Err(Fault::Malformed.into())
            }
        }
    }
}
