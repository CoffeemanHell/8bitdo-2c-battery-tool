//! 8BitDo's original controller firmware 1.09, downloaded only when the user asks, and accepted only if the file's
//! SHA-256 is the known one. (The server speaks plain HTTP; the hash is what makes it trustworthy.)

use crate::error::{bail, Error, Result};
use crate::layout::controller::STOCK_DAT_SHA256;
use crate::patch::{hex, sha256};
use std::io::Read;
use std::time::Duration;

const BASE: &str = "http://dl.8bitdo.com:8080";
const TYPE_ULTIMATE_2C: &str = "75";

/// Bank A of firmware 1.09: the .dat file without its 0x1C-byte header.
pub fn controller_stock() -> Result<Vec<u8>> {
    let net = |e: &dyn std::fmt::Display| Error::msg(format!("Couldn't download the firmware: {e}"));
    // Redirects are followed by hand below, and only within the update server.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .build()
        .into();
    let mut body = vec![];
    agent
        .post(&format!("{BASE}/firmware/select"))
        .header("Beta", "1")
        .header("Type", TYPE_ULTIMATE_2C)
        .send_empty()
        .map_err(|e| net(&e))?
        .into_body()
        .into_reader()
        .take(1 << 20)
        .read_to_end(&mut body)
        .map_err(|e| net(&e))?;
    let list: serde_json::Value = serde_json::from_slice(&body).map_err(|e| net(&e))?;
    let entry = list["list"].as_array().and_then(|l| l.iter().find(|e| (e["version"].as_f64().unwrap_or(0.0) * 100.0).round() == 109.0));
    let Some(path) = entry.and_then(|e| e["filePathName"].as_str()) else {
        bail!("8BitDo's server doesn't list firmware 1.09 for the Ultimate 2C.");
    };
    // The server names the file: only a plain path on that same server is followed (not `@host/...` or `//host/...`).
    if !plain_path(path) {
        bail!("8BitDo's server returned an unexpected download path, so nothing was downloaded.");
    }
    let dat = get_same_origin(&agent, path).map_err(|e| net(&e))?;
    if hex(&sha256(&dat)) != STOCK_DAT_SHA256 || dat.len() < 0x1C {
        bail!("The downloaded file's checksum is not firmware 1.09's, so it was not used.");
    }
    Ok(dat[0x1C..].to_vec())
}

/// GET `path` on the update server, following at most 4 redirects and only to a plain path on that same server.
fn get_same_origin(agent: &ureq::Agent, path: &str) -> std::result::Result<Vec<u8>, String> {
    let mut url = format!("{BASE}{path}");
    for _ in 0..5 {
        let resp = agent.get(&url).call().map_err(|e| e.to_string())?;
        match resp.status().as_u16() {
            200 => {
                let mut dat = vec![];
                resp.into_body().into_reader().take(1 << 22).read_to_end(&mut dat).map_err(|e| e.to_string())?;
                return Ok(dat);
            }
            301 | 302 | 303 | 307 | 308 => match resp.headers().get("Location").and_then(|v| v.to_str().ok()) {
                Some(loc) if plain_path(loc) => url = format!("{BASE}{loc}"),
                _ => return Err("the server redirected to another address, which was refused".into()),
            },
            s => return Err(format!("the server answered with status {s}")),
        }
    }
    Err("too many redirects".into())
}

/// A path on the same server: not `@host/...`, `//host/...` or anything with a backslash or space.
fn plain_path(p: &str) -> bool {
    p.starts_with('/') && !p.starts_with("//") && !p.contains(['@', '\\', ' '])
}

#[cfg(test)]
mod tests {
    use super::plain_path;

    #[test]
    fn only_plain_paths_are_followed() {
        assert!(plain_path("/firmware/a/b.dat"));
        for bad in ["@evil.example/x", "//evil.example/x", "http://evil.example/x", "/a b", "/a\\b", ""] {
            assert!(!plain_path(bad), "{bad}");
        }
    }
}
