//! Unified SketchUp version alias resolution shared across FFI, headless audit/save,
//! and desktop live `save_model` verification.

use std::ffi::c_int;

use serde_json::Value;

/// Canonical SketchUp format version specification parsed from user/CLI/MCP input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkpVersionSpec {
    /// Legacy binary format (SketchUp 3..=8 or 2013..=2020).
    LegacyYear { year: i64, enum_val: c_int },
    /// Any SketchUp 2021+ versionless ZIP container (`2021`, `2021+`, `versionless`, `zip`, `current`, `latest`).
    VersionlessAny,
    /// Specific SketchUp 2022+ versionless build year (e.g. `2026`).
    VersionlessYear { year: i64 },
}

impl SkpVersionSpec {
    /// C API `SUModelVersion` enum value (`SUModelVersion_SU3 = 0` .. `SUModelVersion_Current = 14`).
    pub fn to_c_enum(self) -> c_int {
        match self {
            Self::LegacyYear { enum_val, .. } => enum_val,
            Self::VersionlessAny | Self::VersionlessYear { .. } => 14,
        }
    }

    /// Normalized version string for SketchUp Ruby `Sketchup::Model::VERSION_*` lookup
    /// (returns `None` when the default current-version save should be used).
    pub fn ruby_version_suffix(self) -> Option<String> {
        match self {
            Self::LegacyYear { year, .. } => Some(year.to_string()),
            Self::VersionlessAny | Self::VersionlessYear { .. } => None,
        }
    }
}

/// Normalize user-provided version tokens safely without corrupting words starting with `v`
/// (such as `"versionless"`) or `su`.
pub fn normalize_version_key(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    for prefix in [
        "version_",
        "version-",
        "version ",
        "sketchup_",
        "sketchup-",
        "sketchup ",
        "su_",
        "su-",
        "su ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
            break;
        }
    }
    if let Some(rest) = s.strip_prefix("su") {
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            s = rest.to_string();
        }
    }
    if let Some(rest) = s.strip_prefix('v') {
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            s = rest.to_string();
        }
    }
    s
}

/// Parse any supported SketchUp version string into a unified [`SkpVersionSpec`].
pub fn parse_version_spec(raw: &str) -> Result<SkpVersionSpec, String> {
    let key = normalize_version_key(raw);
    match key.as_str() {
        "latest" | "current" | "2021+" | "versionless" | "zip" | "2021" | "21" => {
            Ok(SkpVersionSpec::VersionlessAny)
        }
        "3" => Ok(SkpVersionSpec::LegacyYear {
            year: 3,
            enum_val: 0,
        }),
        "4" => Ok(SkpVersionSpec::LegacyYear {
            year: 4,
            enum_val: 1,
        }),
        "5" => Ok(SkpVersionSpec::LegacyYear {
            year: 5,
            enum_val: 2,
        }),
        "6" => Ok(SkpVersionSpec::LegacyYear {
            year: 6,
            enum_val: 3,
        }),
        "7" => Ok(SkpVersionSpec::LegacyYear {
            year: 7,
            enum_val: 4,
        }),
        "8" => Ok(SkpVersionSpec::LegacyYear {
            year: 8,
            enum_val: 5,
        }),
        "2013" | "13" => Ok(SkpVersionSpec::LegacyYear {
            year: 2013,
            enum_val: 6,
        }),
        "2014" | "14" => Ok(SkpVersionSpec::LegacyYear {
            year: 2014,
            enum_val: 7,
        }),
        "2015" | "15" => Ok(SkpVersionSpec::LegacyYear {
            year: 2015,
            enum_val: 8,
        }),
        "2016" | "16" => Ok(SkpVersionSpec::LegacyYear {
            year: 2016,
            enum_val: 9,
        }),
        "2017" | "17" => Ok(SkpVersionSpec::LegacyYear {
            year: 2017,
            enum_val: 10,
        }),
        "2018" | "18" => Ok(SkpVersionSpec::LegacyYear {
            year: 2018,
            enum_val: 11,
        }),
        "2019" | "19" => Ok(SkpVersionSpec::LegacyYear {
            year: 2019,
            enum_val: 12,
        }),
        "2020" | "20" => Ok(SkpVersionSpec::LegacyYear {
            year: 2020,
            enum_val: 13,
        }),
        other => {
            if let Ok(n) = other.parse::<i64>() {
                let year = if (22..=99).contains(&n) { 2000 + n } else { n };
                if (2022..=2099).contains(&year) {
                    return Ok(SkpVersionSpec::VersionlessYear { year });
                }
            }
            Err(format!(
                "Unsupported SKP version '{raw}'. Supported: 3..8, 2013..2020, 2021+, 2021..2099, versionless, current, latest"
            ))
        }
    }
}

/// Unified `SUModelVersion` C enum resolver backed by [`parse_version_spec`].
#[cfg(test)]
pub fn parse_model_version(s: &str) -> Result<c_int, String> {
    parse_version_spec(s).map(SkpVersionSpec::to_c_enum)
}

/// Unified expected-version checker backed by [`parse_version_spec`].
pub fn check_expected_version(
    expected: &str,
    header: &Value,
    format_family: &str,
) -> (bool, String) {
    let spec = match parse_version_spec(expected) {
        Ok(s) => s,
        Err(_) => {
            return (
                false,
                format!("unrecognized expected_version value '{expected}'"),
            );
        }
    };

    let major = header.get("major").and_then(|v| v.as_i64());
    let year = header.get("release_year").and_then(|v| v.as_i64());
    let vraw = header
        .get("version_raw")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let got_year = year
        .map(|y| y.to_string())
        .unwrap_or_else(|| "unknown".into());

    match spec {
        SkpVersionSpec::VersionlessAny => {
            let ok = format_family == "versionless_zip" && major.is_some_and(|m| m >= 21);
            (
                ok,
                format!("expected versionless 2021+ SKP, got {vraw} ({format_family})"),
            )
        }
        SkpVersionSpec::VersionlessYear { year: want_year } => {
            let ok = format_family == "versionless_zip"
                && major.is_some_and(|m| m >= 21)
                && year == Some(want_year);
            (
                ok,
                format!(
                    "expected SketchUp {want_year} (versionless_zip), got {got_year} ({vraw}, {format_family})"
                ),
            )
        }
        SkpVersionSpec::LegacyYear {
            year: want_year, ..
        } => {
            let ok = format_family == "legacy_binary"
                && major.is_some_and(|m| m < 21)
                && year == Some(want_year);
            (
                ok,
                format!(
                    "expected SketchUp {want_year} (legacy_binary), got {got_year} ({vraw}, {format_family})"
                ),
            )
        }
    }
}
