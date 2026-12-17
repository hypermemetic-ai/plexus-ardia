use crate::Browser;
use crate::validate;
use crate::wire::{Fault, Result, decode, verify_tab};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

browser_activation! {
    /// Read accessibility data and interact with a tab without pointer coordinates.
    pub mod page {
        use super::{Browser, Fault, json, validate};
        use plexus::Bytes;

        pub struct Page(pub(crate) Browser);

        pub struct Element {
            /// Tab-local reference accepted by click and type.
            #[serde(alias = "ref")]
            pub reference: String,
            pub role: String,
            pub name: Option<String>,
            pub value: Option<String>,
            pub depth: Option<u32>,
            pub disabled: Option<bool>,
            pub focused: Option<bool>,
            pub redacted: Option<bool>,
            pub offscreen: Option<bool>,
            pub expanded: Option<bool>,
            pub checked: Option<bool>,
        }

        pub struct PageView {
            pub tab: String,
            pub title: String,
            pub url: String,
            /// Supply this value as since on the next delta for the same tab and scope.
            pub generation: u64,
            pub focused: Option<String>,
            pub truncated: bool,
            pub elements: Vec<Element>,
        }

        pub struct Changes {
            pub tab: String,
            pub title: String,
            pub url: String,
            pub generation: u64,
            pub focused: Option<String>,
            pub truncated: bool,
            /// Replace the previous element list when present. Never merge a replacement as a patch.
            pub replacement: Option<Vec<Element>>,
            pub reason: Option<String>,
            pub added: Vec<Element>,
            pub changed: Vec<Element>,
            pub removed: Vec<String>,
        }

        pub struct Action {
            pub tab: String,
            pub title: String,
            pub url: String,
            pub navigated: bool,
            /// Whether Ardia observed a quiet page before its settle deadline.
            pub settled: bool,
        }

        pub struct Image {
            pub width: u32,
            pub height: u32,
            /// JPEG image. Axon can write it with --raw-field jpeg.
            pub jpeg: Bytes,
        }

        roles! {
            groups read, act;
            ardia_reader = read;
            ardia_operator = ardia_reader + act;
        }

        impl Page {
            /// Read the accessibility tree. Set interactive to true for controls only.
            /// Limits are 1 to 2000 refs and 1024 to 524288 text bytes.
            #[group(read)]
            pub async fn snapshot(
                &self,
                tab: String,
                interactive: Option<bool>,
                max_refs: Option<u32>,
                max_text_bytes: Option<u32>,
            ) -> Result<PageView, Problem> {
                let options = super::scope(&tab, interactive, max_refs, max_text_bytes)?;
                Ok(super::snapshot(&self.0, &tab, options).await?)
            }

            /// Read changes since a snapshot generation. Repeat the snapshot scope and limits.
            /// Stale or oversized deltas return a replacement.
            #[group(read)]
            pub async fn delta(
                &self,
                tab: String,
                since: u64,
                interactive: Option<bool>,
                max_refs: Option<u32>,
                max_text_bytes: Option<u32>,
            ) -> Result<Changes, Problem> {
                let options = super::scope(&tab, interactive, max_refs, max_text_bytes)?;
                Ok(super::delta(&self.0, &tab, since, options).await?)
            }

            /// Follow an HTTP(S) URL in this tab. Inspect settled before assuming loading finished.
            #[group(act)]
            pub async fn navigate(&self, tab: String, url: String) -> Result<Action, Problem> {
                let url = validate::web_url(&url)?;
                Ok(super::act(&self.0, &tab, json!({"action":"navigate", "url":url})).await?)
            }

            /// Click a reference from a current snapshot. Covered or stale targets are never forced.
            #[group(act)]
            pub async fn click(&self, tab: String, reference: String) -> Result<Action, Problem> {
                let reference = validate::element(&reference)?;
                Ok(super::act(&self.0, &tab, json!({"action":"click","ref":reference})).await?)
            }

            /// Type up to 4096 UTF-8 bytes into a snapshot reference. Clear and submit are opt-in.
            #[group(act)]
            pub async fn type_(
                &self,
                tab: String,
                reference: String,
                text: String,
                clear: Option<bool>,
                submit: Option<bool>,
            ) -> Result<Action, Problem> {
                let reference = validate::element(&reference)?;
                if text.len() > 4096 || text.is_empty() || text.contains('\0') {
                    return Err(Fault::Invalid("Use 1 to 4096 UTF-8 bytes without NUL.").into());
                }
                Ok(super::act(&self.0, &tab, json!({
                    "action":"type", "ref":reference, "text":text, "clear":clear.unwrap_or(false),
                    "submit":submit.unwrap_or(false)
                })).await?)
            }

            /// Capture the viewport as a JPEG. The longest edge defaults to 1280 pixels and may be 64 to 2048.
            #[group(read)]
            pub async fn screenshot(
                &self,
                tab: String,
                max_edge: Option<u32>,
            ) -> Result<Image, Problem> {
                Ok(super::screenshot(&self.0, &tab, max_edge.unwrap_or(1280)).await?)
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    url: String,
    title: String,
    snapshot_gen: f64,
    focused: Option<String>,
    #[serde(default)]
    truncated: bool,
    refs: Vec<page::Element>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Patch {
    url: String,
    title: String,
    snapshot_gen: f64,
    since_gen: f64,
    focused: Option<String>,
    #[serde(default)]
    truncated: bool,
    added: Vec<page::Element>,
    changed: Vec<page::Element>,
    removed: Vec<String>,
}

fn elements(mut refs: Vec<page::Element>) -> Result<Vec<page::Element>> {
    for row in &mut refs {
        validate::element(&row.reference).map_err(|_| Fault::Malformed)?;
        if row.redacted == Some(true) {
            row.value = None;
        }
    }
    Ok(refs)
}

fn scope(
    tab: &str,
    interactive: Option<bool>,
    max_refs: Option<u32>,
    max_text_bytes: Option<u32>,
) -> Result<Value> {
    validate::tab_id(tab)?;
    let mut params = json!({"tab":tab, "interactiveOnly":interactive.unwrap_or(false)});
    if let Some(n) = max_refs {
        if !(1..=2000).contains(&n) {
            return Err(Fault::Invalid("Use a maximum of 1 to 2000 references."));
        }
        params["maxRefs"] = json!(n);
    }
    if let Some(n) = max_text_bytes {
        if !(1024..=524288).contains(&n) {
            return Err(Fault::Invalid("Use a text limit of 1024 to 524288 bytes."));
        }
        params["maxTextBytes"] = json!(n);
    }
    Ok(params)
}

async fn snapshot(browser: &Browser, tab: &str, options: Value) -> Result<page::PageView> {
    let response = browser.call("tabs.snapshot", options).await?;
    verify_tab(&response, tab)?;
    let view: Snapshot = decode(response)?;
    Ok(page::PageView {
        tab: tab.to_owned(),
        title: view.title,
        url: view.url,
        generation: validate::exact_integer(view.snapshot_gen)?,
        focused: view.focused,
        truncated: view.truncated,
        elements: elements(view.refs)?,
    })
}

async fn delta(browser: &Browser, tab: &str, since: u64, options: Value) -> Result<page::Changes> {
    if since > 9_007_199_254_740_991 {
        return Err(Fault::Invalid("Use the generation from a snapshot."));
    }
    let mut params = options.clone();
    params["sinceGen"] = json!(since);
    let response = browser.call("tabs.pageDelta", params).await?;
    verify_tab(&response, tab)?;
    if response["fullRequired"].as_bool().ok_or(Fault::Malformed)? {
        let view = snapshot(browser, tab, options).await?;
        return Ok(page::Changes {
            tab: view.tab,
            title: view.title,
            url: view.url,
            generation: view.generation,
            focused: view.focused,
            truncated: view.truncated,
            replacement: Some(view.elements),
            reason: response["reason"].as_str().map(str::to_owned),
            added: Vec::new(),
            changed: Vec::new(),
            removed: Vec::new(),
        });
    }
    let patch: Patch = decode(response)?;
    if validate::exact_integer(patch.since_gen)? != since {
        return Err(Fault::Malformed);
    }
    Ok(page::Changes {
        tab: tab.to_owned(),
        title: patch.title,
        url: patch.url,
        generation: validate::exact_integer(patch.snapshot_gen)?,
        focused: patch.focused,
        truncated: patch.truncated,
        replacement: None,
        reason: None,
        added: elements(patch.added)?,
        changed: elements(patch.changed)?,
        removed: patch.removed,
    })
}

async fn act(browser: &Browser, tab: &str, mut params: Value) -> Result<page::Action> {
    validate::tab_id(tab)?;
    params["tab"] = json!(tab);
    // Preserve the caller's own snapshot baseline. Waiting for a rendered
    // frame or a main-thread idle callback can stall in a background tab.
    params["observePage"] = json!(false);
    params["frame"] = json!(false);
    params["idle"] = json!(false);
    params["quietMs"] = json!(100);
    params["timeoutMs"] = json!(5000);
    let action = params["action"].clone();
    let result = browser.call("tabs.act", params).await?;
    verify_tab(&result, tab)?;
    if result["action"] != action {
        return Err(Fault::Malformed);
    }
    if !result["inputDelivered"].as_bool().ok_or(Fault::Malformed)? {
        return Err(Fault::NotDelivered);
    }
    if !result["ok"].as_bool().ok_or(Fault::Malformed)? {
        return Err(Fault::Rejected);
    }
    Ok(page::Action {
        tab: tab.to_owned(),
        title: result["title"].as_str().ok_or(Fault::Malformed)?.to_owned(),
        url: result["url"].as_str().ok_or(Fault::Malformed)?.to_owned(),
        navigated: result["navigated"].as_bool().ok_or(Fault::Malformed)?,
        settled: result["settle"]["settled"]
            .as_bool()
            .ok_or(Fault::Malformed)?,
    })
}

async fn screenshot(browser: &Browser, tab: &str, edge: u32) -> Result<page::Image> {
    validate::tab_id(tab)?;
    if !(64..=2048).contains(&edge) {
        return Err(Fault::Invalid("Use a maximum edge of 64 to 2048 pixels."));
    }
    let value = browser
        .call(
            "tabs.screenshot",
            json!({"tab":tab, "format":"jpeg","quality":80,"maxEdge":edge}),
        )
        .await?;
    verify_tab(&value, tab)?;
    let dimension = |key: &str| {
        value[key]
            .as_u64()
            .filter(|&n| n > 0 && n <= u64::from(edge))
            .map(|n| n as u32)
            .ok_or(Fault::Malformed)
    };
    if value["format"] != "jpeg" {
        return Err(Fault::Malformed);
    }
    let jpeg = STANDARD
        .decode(value["data"].as_str().ok_or(Fault::Malformed)?)
        .map_err(|_| Fault::Malformed)?;
    if !jpeg.starts_with(&[0xff, 0xd8, 0xff]) || !jpeg.ends_with(&[0xff, 0xd9]) {
        return Err(Fault::Malformed);
    }
    Ok(page::Image {
        width: dimension("width")?,
        height: dimension("height")?,
        jpeg,
    })
}
