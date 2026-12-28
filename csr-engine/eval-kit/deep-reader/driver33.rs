//! Offline selector process. Owns no model, credentials, or transport to a provider.
//! Only use inside an explicitly authorized, isolated evaluator. Input is trusted.
//! Args: snapshot JSON, ID list, f32 vectors. Line JSON stdin/out is private.
use csr_deep_reader::{deep_reader::Passage, Readers, ScopedSearch};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    time::Instant,
};
fn message(v: Value) {
    println!("{v}");
    io::stdout().flush().unwrap();
}
fn next() -> Option<Value> {
    let mut line = String::new();
    io::stdin().read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}
struct Pipe;
impl Readers for Pipe {
    fn ask(&mut self, s: usize, _: &str, menu: &[usize]) -> Option<String> {
        message(json!({"stage":s,"menu":menu}));
        next()?.as_str().map(str::to_owned)
    }
    fn permutation(&mut self, n: usize) -> Option<Vec<usize>> {
        message(json!({"permutation":n}));
        serde_json::from_value(next()?).ok()
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let input: Value =
        serde_json::from_reader(io::BufReader::new(fs::File::open(&args[1]).unwrap())).unwrap();
    let ids = fs::read_to_string(&args[2]).unwrap();
    let bytes = fs::read(&args[3]).unwrap();
    assert_eq!(bytes.len() % 1536, 0);
    let vectors: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    drop(bytes);

    assert_eq!(input["kind"], "corpus");
    let n = input["ids"].as_array().unwrap().len();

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

    let start = Instant::now();
    let engine = ScopedSearch::new(&items, &vectors, &ids.lines().collect::<Vec<_>>()).unwrap();
    message(json!({"n":n,"cold_ms":start.elapsed().as_secs_f64()*1000.}));
    while let Some(v) = next() {
        if v["enabled"] != true {
            message(json!({"disabled":true}));
            continue;
        }
        let qs: Vec<String> = serde_json::from_value(v["queries"].clone()).unwrap();
        let p: Vec<(String, usize)> = serde_json::from_value(v["primary"].clone()).unwrap();
        let vs: Vec<f32> = serde_json::from_value(v["embeddings"].clone()).unwrap();
        let primary = p
            .iter()
            .map(|(id, s)| (id.as_str(), *s))
            .collect::<Vec<_>>();
        let queries = qs.iter().map(String::as_str).collect::<Vec<_>>();
        let answer = match v["mode"].as_str() {
            Some("passages") => {
                let Ok(candidates) = serde_json::from_value::<Vec<String>>(v["candidates"].clone())
                else {
                    message(json!({"error":"missing candidate list"}));
                    continue;
                };
                let allowed = candidates.iter().map(String::as_str).collect::<Vec<_>>();
                engine.local_or_bounded(
                    true,
                    false,
                    Some(&allowed),
                    &primary,
                    &queries,
                    &vs,
                    &mut Pipe,
                )
            }
            Some("local") => {
                engine.local_or_bounded(true, false, None, &primary, &queries, &vs, &mut Pipe)
            }
            Some("one") => {
                engine.local_or_bounded(true, true, None, &primary, &queries, &vs, &mut Pipe)
            }
            Some("two") | None if v["mode"].is_null() || v["mode"] == "two" => {
                engine.search(true, &primary, &queries, &vs, &mut Pipe)
            }
            _ => Err("unknown mode"),
        };
        match answer {
            Ok(res) => message(
                json!({"primary":res.original,"deep":res.deep,"outcome":format!("{:?}",res.outcome)}),
            ),
            Err(_) => message(json!({"error":"invalid binding"})),
        }
    }
}
