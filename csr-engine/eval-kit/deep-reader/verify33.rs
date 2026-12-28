//! Studio-only replay from one pinned private development snapshot.
//! Args: corpus ID file, little endian row f32, queries JSONL, query f32.
//! stdin contains corpus and checks. No precomputed ranks enter search.
use csr_deep_reader::{deep_reader::Passage, Outcome, Readers, ScopedSearch};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead},
    time::Instant,
};
fn indices(v: &Value) -> Vec<usize> {
    serde_json::from_value(v.clone()).unwrap()
}
fn floats(path: &str) -> Vec<f32> {
    let bytes = fs::read(path).unwrap();
    assert_eq!(bytes.len() % 1536, 0);
    bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}
struct Replay<'a> {
    case: &'a Value,
    verified: usize,
}
impl Readers for Replay<'_> {
    fn ask(&mut self, s: usize, q: &str, menu: &[usize]) -> Option<String> {
        let v = self.case;
        assert_eq!(s, self.verified + 1);
        assert!(q == v["query"]);
        let expected = if s == 1 {
            indices(&v["expected_first"])
        } else {
            let second = indices(&v["expected_second"]);
            indices(&v["shuffle_order"])
                .iter()
                .map(|&i| second[i])
                .collect()
        };
        if expected != menu {
            eprintln!(
                "case {} stage {s} mismatch count {} set delta {} length {}:{}",
                v["i"],
                menu.iter().zip(&expected).filter(|(a, b)| a != b).count(),
                menu.iter().filter(|h| !expected.contains(h)).count(),
                menu.len(),
                expected.len()
            );
            return None;
        }
        self.verified += 1;
        Some(
            v[if s == 1 {
                "first_picks"
            } else {
                "fable_shuffled_picks"
            }]
            .to_string(),
        )
    }
    fn permutation(&mut self, _: usize) -> Option<Vec<usize>> {
        Some(indices(&self.case["shuffle_order"]))
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let ids = fs::read_to_string(&args[1]).unwrap();
    let vectors = floats(&args[2]);
    let cases = fs::read_to_string(&args[3]).unwrap();
    let queries = floats(&args[4]);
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

    let map: HashMap<_, _> = items.iter().map(|r| (r.id, r.session)).collect();
    let start = Instant::now();
    let engine = ScopedSearch::new(&items, &vectors, &ids.lines().collect::<Vec<_>>()).unwrap();
    let cold = start.elapsed().as_secs_f64() * 1000.;
    let mut offset = 0;
    let roles: Vec<_> = input["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    let mut prompts = 0;
    let mut checked = 0;
    let mut matches = 0;
    let mut bypass = 0;
    let mut ms = vec![];
    for (i, line) in cases.lines().enumerate() {
        let v: Value = serde_json::from_str(&it.next().unwrap().unwrap()).unwrap();
        let raw: Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["i"], i);
        assert_eq!(raw["i"], i);
        let qs: Vec<_> = raw["queries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        let page: Vec<_> = raw["page"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                let k = s.as_str().unwrap();
                (k, map[k])
            })
            .collect();
        let len = raw["n"].as_u64().unwrap() as usize * 384;
        let mut replay = Replay {
            case: &v,
            verified: 0,
        };
        let start = Instant::now();
        let result = engine
            .search(
                true,
                &page,
                &qs,
                &queries[offset..offset + len],
                &mut replay,
            )
            .unwrap();
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        // Check the byte-level reader protocol independently of handle identity.
        // Only the opaque request nonce is replaced with a deterministic test value.
        let mut nonce = 0;
        let mut bounded = csr_deep_reader::bounded_reader::BoundedReader::new(
            &items,
            &roles,
            |_| true,
            || {
                nonce += 1;
                Some(format!("{nonce:012x}"))
            },
            |_| Some(indices(&v["shuffle_order"])),
            |s, req| {
                assert!(
                    v["prompts"][s - 1].as_str() == Some(req),
                    "case {i} stage {s} payload mismatch"
                );
                prompts += 1;
                Some(
                    v[if s == 1 {
                        "first_picks"
                    } else {
                        "fable_shuffled_picks"
                    }]
                    .to_string(),
                )
            },
        )
        .unwrap();
        let wire = engine
            .search(
                true,
                &page,
                &qs,
                &queries[offset..offset + len],
                &mut bounded,
            )
            .unwrap();
        assert!(wire.outcome == result.outcome && wire.deep == result.deep);
        offset += len;
        checked += replay.verified;
        assert!(result
            .original
            .iter()
            .copied()
            .eq(indices(&v["page"]).iter().map(|&j| items[j].id)));
        let valid = if indices(&v["expected_first"]).len() == 5 {
            bypass += 1;
            result.outcome == Outcome::Guarded && replay.verified == 0
        } else {
            ms.push(elapsed);
            result.outcome == Outcome::Both && replay.verified == 2
        };
        if valid
            && result
                .deep
                .iter()
                .copied()
                .eq(indices(&v["expected_fable_final"])
                    .iter()
                    .map(|&j| items[j].id))
        {
            matches += 1
        } else {
            eprintln!("case {i} {:?}", result.outcome)
        }
    }
    assert!(it.next().is_none());
    assert_eq!(queries.len(), offset);
    ms.sort_by(f64::total_cmp);
    let k = ms.len();
    assert!(k > 0);
    assert_eq!(checked, k * 2);
    assert_eq!(bypass, 100 - k);
    println!(
        "{}",
        json!({"native_ms_p50":(ms[(k-1)/2]+ms[k/2])/2.,"native_ms_p95":ms[(k*95).div_ceil(100)-1],"cold_index_ms":cold,"verified_prompts":prompts,"verified_menus":checked,"matches":matches,"bypass":bypass,"scope":n})
    );
    assert_eq!(matches, 100);
    assert_eq!(prompts, checked);
}
