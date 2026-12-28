//! Studio-only replay over the pinned, non-public development fixture.
//! Reads local JSONL from stdin. Emits counts and timings only.
#[path = "deep_reader.rs"]
mod deep_reader;
use deep_reader::{parse_indices, DeepReader, Passage};
use serde_json::Value;
use std::io::{self, BufRead};
use std::time::Instant;
fn indices(v: &Value) -> Vec<usize> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|n| usize::try_from(n.as_u64().unwrap()).unwrap())
        .collect()
}
fn ranks(v: &Value) -> Vec<Vec<usize>> {
    v.as_array().unwrap().iter().map(indices).collect()
}
fn validate(a: &[usize], v: &Value, i: usize, part: &str) {
    let b = indices(v);
    if a != b {
        panic!(
            "case {i} {part} mismatch lengths {} {} first difference {:?}",
            a.len(),
            b.len(),
            a.iter().zip(&b).position(|(a, b)| a != b)
        );
    }
}
fn main() {
    let mut it = io::stdin().lock().lines();
    let input: Value = serde_json::from_str(&it.next().unwrap().unwrap()).unwrap();
    assert_eq!(input["kind"], "corpus");
    let n = input["ids"].as_array().unwrap().len();
    assert_eq!(n, 67159);
    let coords: Vec<Vec<i64>> = serde_json::from_value(input["coords"].clone()).unwrap();
    let items: Vec<_> = (0..n)
        .map(|i| Passage {
            id: input["ids"][i].as_str().unwrap(),
            text: input["docs"][i].as_str().unwrap(),
            session: input["sessions"][i].as_u64().unwrap() as usize,
            positions: &coords[i],
            eligible: input["eligible"][i].as_bool().unwrap(),
        })
        .collect();
    let setup = Instant::now();
    let engine = DeepReader::new(&items).unwrap();
    let init = setup.elapsed().as_secs_f64() * 1e3;
    let mut durations = Vec::new();
    let mut triggered = 0;
    for (i, line) in it.enumerate() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        assert_eq!(v["i"], i);
        let query = v["query"].as_str().unwrap();
        let page = indices(&v["page"]);
        let pool = indices(&v["pool"]);
        let lex = indices(&v["first_lexical"]);
        let dense = indices(&v["first_dense"]);
        let lx = ranks(&v["lexical_ranks"]);
        let ds = ranks(&v["dense_ranks"]);
        let mean = indices(&v["semantic"]);
        let t = Instant::now();
        assert_eq!(engine.diverse_page(&page).unwrap(), Some(page.clone()));
        let a = if v.get("fused").and_then(Value::as_bool).unwrap_or(false) {
            engine.first_fused(query, &page, &lx, &ds).unwrap()
        } else {
            engine.first(query, &page, &pool, &lex, &dense).unwrap()
        };
        let picks = parse_indices(&v["first_picks"].to_string(), a.len()).unwrap();
        let seed = engine.choose(&a, &picks).unwrap();
        let b = engine.second(&a, &picks, &lx, &ds, &mean).unwrap();
        let picks2 = parse_indices(&v["second_picks"].to_string(), b.len()).unwrap();
        let out = engine.choose(&b, &picks2).unwrap();
        let order = indices(&v["shuffle_order"]);
        let reply = parse_indices(&v["fable_shuffled_picks"].to_string(), b.len()).unwrap();
        let mapped = reply.iter().map(|j| order[*j]).collect::<Vec<_>>();
        let shuffled = engine.choose(&b, &mapped).unwrap();
        durations.push(t.elapsed().as_secs_f64() * 1e3);
        if a.len() > 5 {
            triggered += 1;
        }
        validate(&a, &v["expected_first"], i, "first");
        validate(&seed, &v["expected_seeds"], i, "first result");
        validate(&b, &v["expected_second"], i, "second");
        validate(&out, &v["expected_final"], i, "second result");
        validate(&mapped, &v["fable_picks"], i, "shuffled indices");
        validate(&shuffled, &v["expected_fable_final"], i, "shuffled result");
    }
    assert_eq!(durations.len(), 100);
    assert_eq!(triggered, 54);
    durations.sort_by(f64::total_cmp);
    println!(
        "{}",
        serde_json::json!({"n":durations.len(),"first_menus":100,"second_menus":100,"seed_pages":100,"opus_pages":100,"fable_pages":100,"triggered":triggered,"init_ms":init,"p50_ms":(durations[49]+durations[50])*0.5,"p95_ms":durations[94],"corpus":n})
    );
}
