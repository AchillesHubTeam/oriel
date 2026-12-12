//! URL-request completions that belong to the UI: favicon decoding,
//! search-engine suggestions, and Network Studio resends.

use gpui::Context;
use oriel_model::{Suggestion, SuggestionKind};
use oriel_netstudio::{ResendSpec, SentResponse};

use crate::app::ChromaRoot;
use crate::host::{HostAction, UrlOutcome};

pub fn handle_url_done(root: &mut ChromaRoot, tag: u64, outcome: UrlOutcome, cx: &mut Context<ChromaRoot>) {
    if let Some(tab_id) = root.favicon_tags.remove(&tag) {
        if let UrlOutcome::Completed { body, .. } = outcome {
            if !body.is_empty() && body.len() <= 512 * 1024 {
                if let Ok(png) = decode_to_png(&body) {
                    if let Some(ui) = root.tab_ui.get_mut(&tab_id) {
                        ui.favicon_png = Some(png);
                    }
                }
            }
        }
        cx.notify();
        return;
    }
    if root.sugg_tag == Some(tag) {
        root.sugg_tag = None;
        if let UrlOutcome::Completed { body, .. } = outcome {
            let text = String::from_utf8_lossy(&body).into_owned();
            root.remote_suggestions = parse_suggestions(&text, &root.prefs);
        }
        cx.notify();
        return;
    }
    if let Some((spec, source)) = root.studio_tags.remove(&tag) {
        let (resp, err) = match outcome {
            UrlOutcome::Completed {
                status,
                final_url,
                headers,
                body,
            } => {
                let mime = headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                    .map(|(_, v)| v.clone());
                (
                    SentResponse {
                        status,
                        mime,
                        headers,
                        body,
                        final_url: Some(final_url),
                        duration_ms: None,
                        error: None,
                    },
                    None,
                )
            }
            UrlOutcome::Failed(e) => (
                SentResponse {
                    status: None,
                    mime: None,
                    headers: Vec::new(),
                    body: Vec::new(),
                    final_url: None,
                    duration_ms: None,
                    error: Some(e.clone()),
                },
                Some(e),
            ),
        };
        let id = root.shared.net.record_sent(&source, &spec, &resp);
        root.studio_sel = Some(id);
        if let Some(e) = err {
            root.toast("Request failed", &e);
        }
        cx.notify();
    }
}

fn decode_to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Kick a search-suggestion fetch for the current address text.
pub fn kick_search_suggestions(root: &mut ChromaRoot, text: &str) {
    if let Some(old) = root.sugg_tag.take() {
        root.enqueue(HostAction::CancelUrlRequest { tag: old });
    }
    root.remote_suggestions.clear();
    if !root.prefs.search_suggestions || text.trim().len() < 2 {
        return;
    }
    if oriel_model::looks_like_address(text) {
        return;
    }
    let Some(url) = suggestion_endpoint(&root.prefs.search_engine, text) else {
        return;
    };
    let tag = root.shared.alloc_tag();
    root.sugg_tag = Some(tag);
    root.enqueue(HostAction::StartUrlRequest {
        tag,
        spec: cef_rs_gpui::url_request_contracts::UrlRequestSpec::get(
            cef_rs_gpui::url_request_contracts::UrlRequestTarget::DefaultProfile,
            url,
        ),
    });
}

fn suggestion_endpoint(engine: &str, q: &str) -> Option<String> {
    let q = oriel_model::url_encode(q);
    let e = engine.to_ascii_lowercase();
    if e.contains("bing") {
        Some(format!(
            "https://api.bing.com/qsonhs.aspx?type=CB&q={q}"
        ))
    } else if e.contains("duckduckgo") {
        Some(format!("https://duckduckgo.com/ac/?q={q}&type=list"))
    } else if e.contains("brave") {
        Some(format!("https://duckduckgo.com/ac/?q={q}&type=list"))
    } else if e.contains("google") {
        Some(format!(
            "https://suggestqueries.google.com/complete/search?client=firefox&q={q}"
        ))
    } else {
        Some(format!("https://duckduckgo.com/ac/?q={q}&type=list"))
    }
}

fn parse_suggestions(body: &str, prefs: &oriel_model::Prefs) -> Vec<Suggestion> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let mut texts: Vec<String> = Vec::new();
    harvest(&v, &mut texts);
    texts.truncate(6);
    texts
        .into_iter()
        .map(|t| Suggestion {
            kind: SuggestionKind::Search,
            title: t.clone(),
            detail: format!("Search {}", prefs.engine_name()),
            url: prefs.search_url(&t),
            tab_id: None,
        })
        .collect()
}

/// Tolerant harvest: Google/DDG `[q, [s...]]`, Bing `{AS:{Results:
/// [{Suggestions:[{Txt}]}]}}`, Brave `{suggestions:[...]}`.
fn harvest(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Array(a) => {
            // [query, [suggestions...]] shape
            if a.len() == 2 {
                if let serde_json::Value::Array(inner) = &a[1] {
                    for item in inner {
                        if let serde_json::Value::String(s) = item {
                            out.push(s.clone());
                        }
                    }
                    return;
                }
            }
            for item in a {
                harvest(item, out);
            }
        }
        serde_json::Value::Object(m) => {
            if let Some(serde_json::Value::String(t)) = m.get("Txt") {
                out.push(t.clone());
            }
            for (k, val) in m {
                if k == "suggestions" || k == "Suggestions" || k == "Results" || k == "AS" {
                    harvest(val, out);
                }
            }
        }
        _ => {}
    }
}

pub fn resend_spec_from_entry(e: &oriel_netstudio::Entry) -> ResendSpec {
    ResendSpec {
        method: e.method.clone(),
        url: e.final_url.clone().unwrap_or_else(|| e.url.clone()),
        headers: Vec::new(),
        body: e.post_body.clone().unwrap_or_default(),
    }
}
