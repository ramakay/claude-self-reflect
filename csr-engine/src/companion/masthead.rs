use super::{
    array, num,
    paths::epoch,
    pyfmt::{round, short},
    string,
};
use chrono::{Local, TimeZone};
use serde_json::{json, Value};

pub use super::sources::{
    account_limits, compacting_info, csr_status, csr_status_at, kept_status, threshold,
    usage_fields,
};

pub fn seconds_of(value: &Value) -> Option<f64> {
    let n = value
        .as_f64()
        .map(|v| if v > 1e11 { v / 1000. } else { v })
        .or_else(|| value.as_str().and_then(epoch))?;
    (n.is_finite() && (0.0..253402300000.).contains(&n)).then_some(n)
}
pub fn percent_of(v: &Value) -> Option<f64> {
    v.as_f64().filter(|v| v.is_finite())
}
pub fn ctx_amber() -> f64 {
    threshold("CC_CTX_AMBER_TOKENS", 100000.)
}
pub fn ctx_red() -> f64 {
    threshold("CC_CTX_RED_TOKENS", 400000.)
}
pub fn ctx_hot() -> f64 {
    threshold("CC_CTX_HOT_TOKENS", 200000.)
}
pub fn ctx_now(fields: &Value, at: Option<f64>, s: &Value) -> (Option<f64>, Option<f64>) {
    let (tokens, size, _) = context_reading(fields, at, s);
    (tokens, size)
}

fn context_reading(
    fields: &Value,
    at: Option<f64>,
    s: &Value,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let w = &fields["context_window"];
    let size = percent_of(&w["context_window_size"]).filter(|n| *n > 0.);
    if let Some(reply) = array(&s["main"])
        .iter()
        .max_by(|a, b| num(&a[0]).total_cmp(&num(&b[0])))
    {
        if num(&reply[0]) > at.unwrap_or(0.) + 5. && num(&reply[1]) > 0. {
            return (reply[1].as_f64(), size, reply[0].as_f64());
        }
    }
    let tokens = percent_of(&w["total_input_tokens"]).or_else(|| {
        w["current_usage"].is_object().then(|| {
            [
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            ]
            .iter()
            .map(|k| num(&w["current_usage"][k]))
            .sum()
        })
    });
    (tokens.filter(|n| *n > 0.), size, at)
}
pub fn median_of(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut vals = values.to_vec();
    vals.sort_by(f64::total_cmp);
    let i = vals.len() / 2;
    Some(if vals.len() % 2 == 1 {
        vals[i]
    } else {
        (vals[i - 1] + vals[i]) / 2.
    })
}
pub fn median_last(values: &[f64], default: f64) -> (f64, bool) {
    let v: Vec<_> = values
        .iter()
        .copied()
        .filter(|n| n.is_finite() && *n > 0.)
        .collect();
    median_of(&v[v.len().saturating_sub(5)..])
        .map(|n| {
            (
                if v.len() % 2 == 1 {
                    n
                } else {
                    (n + 0.5).floor()
                },
                true,
            )
        })
        .unwrap_or((default, false))
}
pub fn floor_of(sizes: &Value) -> (f64, bool) {
    let values: Vec<_> = array(sizes)
        .iter()
        .filter_map(|row| {
            if row.is_array() {
                row.get(1).and_then(Value::as_f64)
            } else {
                row.as_f64()
            }
        })
        .collect();
    median_last(&values, 65000.)
}
pub fn summary_of(sizes: &Value) -> (f64, bool) {
    let values: Vec<_> = array(sizes).iter().filter_map(Value::as_f64).collect();
    median_last(&values, 21700.)
}
pub fn ttl_seconds(text: &str) -> Option<f64> {
    static TTL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\s*(\d+(?:\.\d+)?)\s*([smhd])\s*$").unwrap()
    });
    let c = TTL.captures(text)?;
    let factor = match &c[2] {
        "s" => 1.,
        "m" => 60.,
        "h" => 3600.,
        "d" => 86400.,
        _ => return None,
    };
    let n = c[1].parse::<f64>().ok()? * factor;
    (n > 0. && n <= 86400.).then_some(n)
}
pub fn span(seconds: f64) -> String {
    let h = (seconds / 3600.).floor() as i64;
    let m = (seconds.rem_euclid(3600.) / 60.).floor() as i64;
    if h != 0 {
        format!("{h}h{m:02}m")
    } else {
        format!("{m}m")
    }
}
pub fn cache_info(cache: &Value, now: f64) -> Value {
    let mut out = json!({
        "text": "CACHE --",
        "sev": "normal",
        "long": "--",
        "cold": false,
        "left": null,
        "ttl": null,
    });
    if !cache.is_object() {
        return out;
    }
    if let Some(reuse) = cache["reuse_percent"]
        .as_f64()
        .filter(|n| (0.0..=100.0).contains(n))
    {
        out["reuse_percent"] = json!(reuse);
    }
    if let Some(tokens) = cache["reuse_tokens"].as_u64().or_else(|| {
        cache["reuse_tokens"]
            .as_f64()
            .filter(|n| *n >= 0.)
            .map(|n| n as u64)
    }) {
        out["reuse_tokens"] = json!(tokens);
    }
    let mut expires = seconds_of(&cache["expires_at"]);
    let cost = percent_of(&cache["recache_tokens_if_cold"])
        .filter(|n| *n > 0.)
        .map(|n| format!(" ~{}", short(n)))
        .unwrap_or_default();
    if cache["warm"] == false || expires.is_some_and(|n| n <= now) {
        out["text"] = json!(format!("CACHE COLD{cost}"));
        out["sev"] = json!("amber");
        out["long"] = json!(format!(
            "COLD{}",
            if cost.is_empty() {
                String::new()
            } else {
                format!(" · re-reads{cost}")
            }
        ));
        out["cold"] = json!(true);
        return out;
    }
    if expires.is_some_and(|n| n - now > 86400.) {
        expires = None;
    }
    let Some(expires) = expires else {
        if cache["warm"] != true {
            return out;
        }
        let ttl = string(&cache["ttl"]).trim();
        let ttl = super::render::text::one_line(ttl, 8);
        out["text"] = json!(format!(
            "CACHE {}",
            if ttl.is_empty() { "WARM" } else { &ttl }
        ));
        out["long"] = json!(format!(
            "WARM{}",
            if ttl.is_empty() {
                String::new()
            } else {
                format!(" · ttl {ttl}")
            }
        ));
        return out;
    };
    let left = expires - now;
    out["left"] = json!(left);
    out["ttl"] = json!(ttl_seconds(string(&cache["ttl"])).map(|n| n.max(left)));
    if left < 60. {
        out["text"] = json!("CACHE <1m");
        out["sev"] = json!("amber");
        out["long"] = json!("WARM · under 1m left");
    } else {
        out["text"] = json!(format!("CACHE {}", span(left)));
        out["sev"] = json!(if left >= 300. { "normal" } else { "amber" });
        out["long"] = json!(format!("WARM · {} left", span(left)));
    }
    out
}
pub fn reset_label(resets: f64, now: f64) -> String {
    let Some(when) = Local.timestamp_opt(resets as i64, 0).single() else {
        return String::new();
    };
    let today = Local
        .timestamp_opt(now as i64, 0)
        .single()
        .map(|v| v.date_naive());
    when.format(if Some(when.date_naive()) == today {
        "%H:%M"
    } else {
        "%a %H:%M"
    })
    .to_string()
}
pub fn pace_of(code: &str, resets: Option<f64>, now: f64) -> Option<f64> {
    let len = match code {
        "5H" => 18000.,
        "7D" => 604800.,
        _ => return None,
    };
    let left = resets? - now;
    (left > 0. && left <= len).then_some(1. - left / len)
}
pub fn quota_slot(code: &str, window: &Value, now: f64) -> Value {
    let used = percent_of(&window["used_percentage"]);
    let mut out = json!({
        "code": code,
        "text": format!("{code} --"),
        "sev": "normal",
        "used": null,
        "resets": null,
        "stale": false,
        "pace": null,
    });
    let Some(used) = used else {
        return out;
    };
    // Only a figure read apart from the session's own windows carries its time.
    if window["at"].is_number() {
        out["at"] = window["at"].clone();
    }
    let resets = seconds_of(&window["resets_at"]);
    out["resets"] = json!(resets);
    if resets.is_some_and(|n| n <= now) {
        out["stale"] = json!(true);
        out["sev"] = json!("amber");
        return out;
    }
    out["used"] = json!(used);
    out["pace"] = json!(pace_of(code, resets, now));
    out["sev"] = json!(if used >= 90. {
        "red"
    } else if used > 70. {
        "amber"
    } else {
        "normal"
    });
    let mut text = format!("{code} {}%", round(used) as i64);
    if used > 70. {
        if let Some(at) = resets {
            text.push_str(&format!(" ↻{}", reset_label(at, now)));
        }
    }
    out["text"] = json!(text);
    out
}
pub fn compaction_cost(floor: f64, context: f64, summary: f64) -> f64 {
    floor * 2. + summary * 5. + context * 0.1
}
pub fn request_saving(floor: f64, context: f64) -> f64 {
    (context - floor) * 0.1
}
pub fn payback_requests(floor: f64, context: f64, summary: f64) -> Option<f64> {
    let saved = request_saving(floor, context);
    (saved > 0.).then(|| compaction_cost(floor, context, summary) / saved)
}
pub fn requests_per_turn(main: &Value, prompts: &Value) -> Option<f64> {
    let mut times: Vec<_> = array(main).iter().map(|r| num(&r[0])).collect();
    times.sort_by(f64::total_cmp);
    let mut prompts: Vec<_> = array(prompts).iter().map(num).collect();
    prompts.sort_by(f64::total_cmp);
    let counts: Vec<_> = prompts
        .windows(2)
        .map(|w| times.partition_point(|t| *t < w[1]) - times.partition_point(|t| *t < w[0]))
        .filter(|n| *n > 0)
        .collect();
    let counts = &counts[counts.len().saturating_sub(10)..];
    (counts.len() >= 2).then(|| counts.iter().sum::<usize>() as f64 / counts.len() as f64)
}
pub fn turn_ends(main: &Value, prompts: &Value) -> Vec<(f64, f64)> {
    let mut main: Vec<_> = array(main)
        .iter()
        .map(|r| (num(&r[0]), num(&r[1])))
        .collect();
    main.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut prompts: Vec<_> = array(prompts).iter().map(num).collect();
    prompts.sort_by(f64::total_cmp);
    prompts
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let end = prompts.get(i + 1).copied().unwrap_or(f64::INFINITY);
            let low = main.partition_point(|r| r.0 < *t);
            let high = main.partition_point(|r| r.0 < end);
            (high > low).then(|| (*t, main[high - 1].1))
        })
        .collect()
}
pub fn payback_slot(
    floor: f64,
    measured: bool,
    tokens: f64,
    summary: f64,
    per_turn: Option<f64>,
) -> Value {
    if tokens < 180589. {
        return json!({
            "text": "",
            "sev": "normal",
            "forms": [],
        });
    }
    let requests = payback_requests(floor, tokens, summary);
    let turns = requests.map(|n| n / per_turn.unwrap_or(1.));
    if turns.is_none_or(|n| n > 15.) {
        let s = format!(
            "♻ >15 {}",
            if per_turn.is_some() {
                "prompts"
            } else {
                "calls"
            }
        );
        return json!({
            "text": s,
            "sev": "normal",
            "forms": [s],
        });
    }
    let requests = requests.unwrap();
    let calls = (requests + 0.5).floor().max(1.) as i64;
    let mut forms = vec![];
    if let Some(per) = per_turn {
        let n = (requests / per).ceil().max(1.) as i64;
        forms.push(format!(
            "♻ ~{n} {}",
            if n == 1 { "prompt" } else { "prompts" }
        ));
    }
    forms.push(format!(
        "♻ {}{calls} {}",
        if measured { "" } else { "~" },
        if calls == 1 { "call" } else { "calls" }
    ));
    json!({
        "text": forms[0],
        "forms": forms,
        "sev": if turns.unwrap() <= 1. {
            "amber"
        } else if turns.unwrap() <= 3. {
            "advisory"
        } else {
            "normal"
        },
    })
}
pub fn gauges(
    fields: &Value,
    at: Option<f64>,
    s: &Value,
    now: f64,
    limits: &Value,
    sts: &Value,
) -> Value {
    let (tokens, size, context_at) = context_reading(fields, at, s);
    let sev = if tokens.is_none_or(|n| n < ctx_amber()) {
        "normal"
    } else if tokens.unwrap() < ctx_red() {
        "amber"
    } else {
        "red"
    };
    let (floor, measured) = floor_of(&s["compact_sizes"]);
    let summary = summary_of(&s["summary_sizes"]).0;
    let payback = tokens
        .map(|n| {
            payback_slot(
                floor,
                measured,
                n,
                summary,
                requests_per_turn(&s["main"], &s["prompts"]),
            )
        })
        .unwrap_or(json!({
            "text": "♻ --",
            "sev": "normal",
        }));
    let rates = if fields["rate_limits"]
        .as_object()
        .is_some_and(|v| !v.is_empty())
    {
        &fields["rate_limits"]
    } else {
        limits
    };
    let mut quotas = vec![
        quota_slot("5H", &rates["five_hour"], now),
        quota_slot("7D", &rates["seven_day"], now),
    ];
    quotas.sort_by(|a, b| {
        a["used"]
            .as_f64()
            .map(|v| -v)
            .unwrap_or(1.)
            .total_cmp(&b["used"].as_f64().map(|v| -v).unwrap_or(1.))
    });
    let ends = turn_ends(&s["main"], &s["prompts"]);
    let since = array(&s["compacts"]).iter().map(num).fold(0., f64::max);
    let vals: Vec<_> = ends
        .iter()
        .filter(|(t, _)| *t > since)
        .map(|(_, c)| *c)
        .collect();
    let diffs: Vec<_> = vals.windows(2).map(|w| w[1] - w[0]).collect();
    let trend = if vals.len() < 3 {
        None
    } else {
        median_of(&diffs[diffs.len().saturating_sub(5)..])
    };
    let breakdown = match (tokens, size) {
        (Some(n), Some(size)) => super::breakdown::figure_for(
            &s["breakdown"],
            n,
            size,
            super::vendor_copy::session_provider(string(&s["id"])),
        ),
        _ => Value::Null,
    };
    let mut g = json!({
        "ctx": {
            "tokens": tokens,
            "size": size,
            "sev": sev,
        },
        "breakdown": breakdown,
        "start": super::start::figure(s),
        "asks": array(&s["asked"]).len(),
        "band": {"low": super::app::state::BAND_LOW, "high": super::app::state::BAND_HIGH},
        "floor": {
            "tokens": floor,
            "measured": measured,
        },
        "trend": trend,
        "turns": ends
            .iter()
            .rev()
            .take(24)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|(_, c)| *c)
            .collect::<Vec<_>>(),
        "payback": payback,
        "cache": cache_info(&fields["prompt_cache"], now),
        "quotas": quotas,
        "sts": if sts.is_object() {
            sts.clone()
        } else {
            json!({
                "sev": null,
                "inop": [],
            })
        },
        "compacting": null,
    });
    if tokens.is_some() {
        if let Some(at) = context_at {
            g["ctx"]["observed_at"] = json!(at);
        }
    }
    // The Antigravity CLI's reading (agy.rs) and Claude's per-model weekly shares (claude_quota.rs)
    // ride with the account's windows and are the account's, so they are kept whichever windows
    // the session's own figures supplied.
    for key in ["agy", "agy_login", "scoped"] {
        if limits[key].is_object() || limits[key].is_array() {
            g[key] = limits[key].clone();
        }
    }
    if limits["scoped_at"].is_number() {
        g["scoped_at"] = limits["scoped_at"].clone();
    }
    g
}

pub fn clock_text(seconds: f64) -> String {
    let s = seconds as i64;
    format!("{}:{:02}", s.div_euclid(60), s.rem_euclid(60))
}
pub fn compaction_bar(elapsed: f64, high: f64, width: usize) -> String {
    let cells = if high != 0. {
        (elapsed / high).clamp(0., 1.) * width as f64
    } else {
        0.
    };
    let full = cells as usize;
    if full >= width {
        return "█".repeat(width);
    }
    let fractions = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let tail = fractions[((cells - full as f64) * 8.) as usize];
    let mut out = "█".repeat(full);
    out.push_str(tail);
    out.push_str(&"░".repeat(width - full - usize::from(!tail.is_empty())));
    out
}
pub fn compacting_slot(info: &Value, bar: bool, range: bool) -> (String, &'static str) {
    let usual = &info["usual"];
    let elapsed = num(&info["elapsed"]);
    let mut text = format!(
        "{} {}",
        if info["trigger"] == "auto" {
            "♻A"
        } else {
            "♻"
        },
        clock_text(elapsed)
    );
    if usual.is_object() && bar {
        text.push_str(&format!(
            " {}",
            compaction_bar(elapsed, num(&usual["high"]), 8)
        ));
        if range {
            text.push_str(&format!(
                " {}–{}",
                clock_text(num(&usual["low"])),
                clock_text(num(&usual["high"]))
            ));
        }
    }
    (
        text,
        if usual.is_object() && elapsed > num(&usual["high"]) {
            "amber"
        } else {
            "advisory"
        },
    )
}
pub fn gauges_compacting(
    fields: &Value,
    at: Option<f64>,
    s: &Value,
    now: f64,
    limits: &Value,
    sts: &Value,
    compacting: &Value,
) -> Value {
    let mut g = gauges(fields, at, s, now, limits, sts);
    if compacting.is_object() {
        let (text, sev) = compacting_slot(compacting, true, true);
        g["payback"] = json!({
            "text": text,
            "sev": sev,
        });
        g["compacting"] = compacting.clone();
    }
    g
}
