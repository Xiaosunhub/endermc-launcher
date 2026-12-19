//! URL mirror rewriting support, primarily useful for users located in mainland
//! China where the official Mojang/Fabric endpoints can be slow or unstable.
//!
//! The mirror is configured through the `PMC_MIRROR` environment variable:
//! 
//! - Unset or empty: no rewriting at all, official endpoints are used (default).
//! - `bmclapi` (case insensitive): use the public BMCLAPI mirror.
//! - Any other value: interpreted as a custom mirror base URL, it must be
//!   compatible with the BMCLAPI path layout (same rewrite rules).
//! 
//! Only well-known official endpoints are rewritten, any other URL (e.g. auth
//! endpoints) is always kept as-is:
//! 
//! | Official endpoint                        | Mirror path  |
//! |------------------------------------------|--------------|
//! | `launchermeta.mojang.com/<path>`         | `/<path>`    |
//! | `piston-meta.mojang.com/<path>`          | `/<path>`    |
//! | `piston-data.mojang.com/<path>`          | `/<path>`    |
//! | `libraries.minecraft.net/<path>`         | `/maven/<path>` |
//! | `resources.download.minecraft.net/<path>`| `/assets/<path>` |
//! | `meta.fabricmc.net/<path>`               | `/fabric-meta/<path>` |

use std::env;
use std::sync::OnceLock;

/// The base URL of the public BMCLAPI mirror.
pub const BMCLAPI_BASE: &str = "https://bmclapi2.bangbang93.com";

/// The environment variable used to configure the mirror.
pub const MIRROR_ENV_VAR: &str = "PMC_MIRROR";

/// Prefix rewrites applied to official endpoints, each tuple is 
/// `(official prefix, mirror path prefix)`. The official prefix must end with 
/// a slash, and the mirror prefix must either be empty (path is kept as-is) or
/// end with a slash as well.
const PREFIX_REWRITES: [(&str, &str); 6] = [
    ("https://launchermeta.mojang.com/", ""),
    ("https://piston-meta.mojang.com/", ""),
    ("https://piston-data.mojang.com/", ""),
    ("https://libraries.minecraft.net/", "maven/"),
    ("https://resources.download.minecraft.net/", "assets/"),
    ("https://meta.fabricmc.net/", "fabric-meta/"),
];

/// Cached mirror base URL, `Some(None)` means the environment has been checked
/// but no mirror is enabled.
static MIRROR_BASE: OnceLock<Option<Box<str>>> = OnceLock::new();

/// Return the configured mirror base URL, or `None` if the mirror is disabled.
/// This reads the `PMC_MIRROR` environment variable on first call and caches 
/// the result for the whole process lifetime.
pub fn mirror_base() -> Option<&'static str> {
    MIRROR_BASE
        .get_or_init(|| {
            let Ok(raw) = env::var(MIRROR_ENV_VAR) else {
                return None;
            };
            normalize_mirror_base(&raw)
        })
        .as_deref()
}

/// Normalize a raw mirror configuration value, same semantics as the env var.
fn normalize_mirror_base(raw: &str) -> Option<Box<str>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.eq_ignore_ascii_case("bmclapi") || raw.eq_ignore_ascii_case("bmclapi2.bangbang93.com") {
        return Some(BMCLAPI_BASE.into());
    }
    // Custom mirror base, trim any trailing slashes.
    Some(raw.trim_end_matches('/').into())
}

/// Programmatic override of the mirror configuration, must be called before the
/// first [`mirror_base()`] call, returns false if the mirror is already resolved.
pub fn set_mirror_override(value: Option<&str>) -> bool {
    let value = value.map(normalize_mirror_base).flatten();
    MIRROR_BASE.set(value).is_ok()
}

/// Rewrite the given URL using the configured mirror. If no mirror is enabled
/// or the URL does not match any known official endpoint, the URL is returned
/// unchanged.
pub fn mirror_url(url: &str) -> String {
    let Some(base) = mirror_base() else {
        return url.to_string();
    };
    for (official_prefix, mirror_prefix) in PREFIX_REWRITES {
        if let Some(rest) = url.strip_prefix(official_prefix) {
            if mirror_prefix.is_empty() {
                return format!("{base}/{rest}");
            } else {
                return format!("{base}/{mirror_prefix}{rest}");
            }
        }
    }
    url.to_string()
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn disabled_mirror() {
        // Default test environment has no PMC_MIRROR set.
        if env::var(MIRROR_ENV_VAR).is_err() {
            assert_eq!(mirror_url("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json"), 
                "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");
        }
    }

}
