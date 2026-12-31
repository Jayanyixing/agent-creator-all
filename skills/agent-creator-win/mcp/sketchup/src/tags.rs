//! Native tag/category and scene preprocessing (SketchUp MCP 1.10.0).
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

fn standards() -> &'static Value {
    static TABLE: OnceLock<Value> = OnceLock::new();
    TABLE.get_or_init(|| {
        serde_json::from_str(include_str!("../native_data/standards.json")).unwrap()
    })
}
fn language(values: impl Iterator<Item = String>) -> &'static str {
    static VI: OnceLock<Regex> = OnceLock::new();
    let pattern=VI.get_or_init(||Regex::new(r"(?i)[ơưạảấầẩẫậắằẳẵặẹẻẽếềểễệỉịọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ]|(?:^|[\s,.\-])(phòng|khách|nhà|đá|đèn)(?:$|[\s,.\-])").unwrap());
    if values
        .into_iter()
        .any(|s| pattern.is_match(&s.nfc().collect::<String>()))
    {
        "vi"
    } else {
        "en"
    }
}
fn style(name: &str, lang: Option<&str>) -> Option<Value> {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let re = TAG.get_or_init(|| {
        Regex::new(r"^([A-Za-z]{2,3})(?:[-_ ]?([0-9]{1,3}))?(?:[\s\-_.:]|$)").unwrap()
    });
    let m = re.captures(name.trim())?;
    let code = m[1].to_ascii_uppercase();
    let tag = standards()["TAG_STANDARD"].get(&code)?;
    let lang = lang.unwrap_or_else(|| language(std::iter::once(name.to_string())));
    let folder = format!("{} {}", code, tag[lang].as_str()?);
    let rgb = hex::decode(tag["color"].as_str()?.strip_prefix('#')?).ok()?;
    let n = m
        .get(2)
        .and_then(|x| x.as_str().parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let f = [0., 0.3, -0.25, 0.5, -0.4, 0.15, -0.12, 0.65][(n - 1) % 8];
    let color = rgb
        .into_iter()
        .map(|v| {
            let x = f64::from(v);
            (if f >= 0. {
                x + (255. - x) * f
            } else {
                x * (1. + f)
            })
            .round() as u8
        })
        .collect::<Vec<_>>();
    Some(json!({"folder":folder,"folder_code":code,"color":color}))
}

pub(crate) fn prepare<'a>(tool: &'a str, a: &mut Value) -> &'a str {
    match tool {
        "setup_tags" => {
            let mut list = vec![];
            for t in a["tags"].as_array().unwrap() {
                let name = t
                    .as_str()
                    .or_else(|| t["name"].as_str())
                    .unwrap_or("")
                    .trim();
                let mut entry = style(name, a["language"].as_str()).unwrap_or_else(|| json!({}));
                entry["name"] = json!(name);
                if t["folder"].as_str().is_some_and(|s| !s.is_empty()) {
                    entry["folder"] = t["folder"].clone();
                    entry.as_object_mut().unwrap().remove("folder_code");
                }
                if t["color"].as_str().is_some_and(|s| !s.is_empty()) {
                    entry["color"] = t["color"].clone();
                }
                list.push(entry);
            }
            *a = json!({"tags":list,"update_existing":a["update_existing"]});
            "create_tags"
        }
        "create_room" => {
            let names = [&a["floor"], &a["walls"], &a["ceiling"], &a["skirting"]]
                .into_iter()
                .chain(a["openings"].as_array().into_iter().flatten())
                .chain(
                    a["walls"]["by_edge"]
                        .as_object()
                        .into_iter()
                        .flat_map(|m| m.values()),
                )
                .filter_map(|v| v["tag"].as_str())
                .filter(|s| style(s, Some("en")).is_some())
                .collect::<Vec<_>>();
            let lang = a["language"].as_str().unwrap_or_else(|| {
                language(
                    a["name"]
                        .as_str()
                        .into_iter()
                        .chain(names.iter().copied())
                        .map(str::to_string),
                )
            });
            let styles = names
                .into_iter()
                .filter_map(|name| style(name, Some(lang)).map(|v| (name.to_string(), v)))
                .collect::<Map<_, _>>();
            a["language"] = json!(lang);
            a["tag_styles"] = Value::Object(styles);
            tool
        }
        "create_scenes" => {
            let mut labels = json!({});
            for (k, input) in [
                ("plan", "plan"),
                ("ceiling", "ceiling"),
                ("floor", "floor"),
                ("elev", "elevation"),
                ("persp", "perspective"),
                ("look", "looking"),
                ("sections", "section_tag"),
            ] {
                let v = &a["labels"][input];
                if v.as_str().is_some_and(|x| !x.is_empty()) {
                    labels[k] = v.clone();
                }
            }
            *a = json!({"kinds":a["kinds"],"rooms":a["rooms"],"cut_height":a["cut_height_mm"],"language":a["language"],"replace":a["replace"],"codes":standards()["SCENE_CODES"],"labels":labels});
            tool
        }
        "purge_unused" => {
            let keep = standards()["TAG_STANDARD"]
                .as_object()
                .unwrap()
                .keys()
                .filter(|_| a["keep_standard_tags"] == true)
                .collect::<Vec<_>>();
            *a = json!({"purge_only":true,"keep_codes":keep});
            "check_model"
        }
        "insert_furniture" | "create_box" | "create_shape" | "create_lines"
        | "insert_component" | "set_tag" | "make_group" => {
            if tool == "insert_furniture" {
                if a["language"].is_null() {
                    let lang = language(
                        [&a["name"], &a["tag"]]
                            .into_iter()
                            .chain(
                                a["materials"]
                                    .as_object()
                                    .into_iter()
                                    .flat_map(|m| m.values()),
                            )
                            .filter_map(Value::as_str)
                            .map(str::to_string),
                    );
                    a["language"] = json!(lang);
                }
                if a["options"]["fridge"] == "none" {
                    a["options"].as_object_mut().unwrap().remove("fridge");
                }
            }
            if let Some(s) = a["tag"]
                .as_str()
                .and_then(|name| style(name, a["language"].as_str()))
            {
                a["tag_style"] = s;
            }
            tool
        }
        _ => tool,
    }
}
