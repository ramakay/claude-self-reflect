use super::*;

fn node(id: &str, h: f32, kids: Vec<Branch>) -> Branch {
    Branch {
        id: id.into(),
        h,
        grow: 0.,
        kids,
    }
}

fn room() -> (Branch, Vec<Branch>) {
    let lead = node(
        "lead",
        68.,
        vec![
            node(
                "a1",
                62.,
                vec![node("g1", 46., vec![]), node("g2", 46., vec![])],
            ),
            node("a2", 46., vec![]),
            node("done", 28., vec![]),
        ],
    );
    let sessions = vec![
        node(
            "s1",
            68.,
            vec![node("r1", 62., vec![]), node("r2", 46., vec![])],
        ),
        node("s2", 68., vec![]),
        node("s3", 28., vec![]),
    ];
    (lead, sessions)
}

fn overlap(a: &Placed, b: &Placed) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// Two straight runs cross: one upright, one level, each strictly inside the other.
fn cross(a: &[[f32; 2]], b: &[[f32; 2]]) -> bool {
    let one = |v: &[[f32; 2]], h: &[[f32; 2]]| {
        let upright = (v[0][0] - v[1][0]).abs() < 0.01;
        let level = (h[0][1] - h[1][1]).abs() < 0.01;
        if !upright || !level {
            return false;
        }
        let x = v[0][0];
        let y = h[0][1];
        x > h[0][0].min(h[1][0]) + 0.01
            && x < h[0][0].max(h[1][0]) - 0.01
            && y > v[0][1].min(v[1][1]) + 0.01
            && y < v[0][1].max(v[1][1]) - 0.01
    };
    one(a, b) || one(b, a)
}

/// Whether a run passes through the inside of a box.
fn through(run: &[[f32; 2]], b: &Placed) -> bool {
    let (x0, x1) = (run[0][0].min(run[1][0]), run[0][0].max(run[1][0]));
    let (y0, y1) = (run[0][1].min(run[1][1]), run[0][1].max(run[1][1]));
    x1 > b.x + 0.01 && x0 < b.x + b.w - 0.01 && y1 > b.y + 0.01 && y0 < b.y + b.h - 0.01
}

fn check(plan: &Plan, w: f32) {
    for (i, a) in plan.boxes.iter().enumerate() {
        assert!(a.x >= 0. && a.x + a.w <= w + 0.01 && a.w > 60., "{a:?}");
        assert!(a.y + a.h <= plan.height + 0.01, "{a:?}");
        for b in &plan.boxes[i + 1..] {
            assert!(!overlap(a, b), "{a:?} {b:?}");
        }
    }
    for (i, a) in plan.links.iter().enumerate() {
        for run in a.points.windows(2) {
            assert!(
                (run[0][0] - run[1][0]).abs() < 0.01 || (run[0][1] - run[1][1]).abs() < 0.01,
                "slanted {a:?}"
            );
            for b in &plan.boxes {
                assert!(!through(run, b), "{a:?} goes through {b:?}");
            }
            for other in &plan.links[i + 1..] {
                for second in other.points.windows(2) {
                    assert!(!cross(run, second), "{a:?} crosses {other:?}");
                }
            }
        }
    }
}

#[test]
fn map_boxes_never_overlap_and_lines_never_cross() {
    let (lead, sessions) = room();
    for w in [330., 370., 462., 528.] {
        let plan = layout(&lead, &sessions, w);
        check(&plan, w);
        assert_eq!(plan.boxes.len(), 11);
        // Every node but the root has one line into it.
        assert_eq!(plan.links.len(), 10);
        for b in &plan.boxes[1..] {
            assert_eq!(
                plan.links.iter().filter(|l| l.to == b.id).count(),
                1,
                "{}",
                b.id
            );
        }
    }
}

#[test]
fn org_is_a_vertical_hierarchy_with_live_subtrees() {
    let (lead, sessions) = room();
    for w in [330., 370., 462., 528.] {
        let plan = layout_org(&lead, &sessions, w);
        check(&plan, w);
        assert_eq!(plan.boxes.len(), 11);
        assert_eq!(plan.links.len(), 10);
        for b in &plan.boxes[1..] {
            let incoming: Vec<_> = plan.links.iter().filter(|l| l.to == b.id).collect();
            assert_eq!(incoming.len(), 1);
            let parent = plan.at(&incoming[0].from).unwrap();
            assert!(b.y >= parent.y + parent.h);
            // A worker is moved right under the one it works for.
            if parent.id != "lead" {
                assert_eq!(b.x, parent.x + NEST);
            }
        }
        let top = plan.at("lead").unwrap();
        assert_eq!((top.x, top.y, top.w), (0., 0., w));
        // In a roomy panel the branches stand in two columns, so the tree is lower than a list.
        let lefts: BTreeSet<i32> = ["s1", "s2", "s3", "a1", "a2", "done"]
            .iter()
            .map(|id| plan.at(id).unwrap().x as i32)
            .collect();
        assert_eq!(lefts.len(), if w >= TWO_COLUMNS { 2 } else { 1 });
        let mut folded = lead.clone();
        folded.kids.clear();
        let compact = layout_org(&folded, &sessions, w);
        check(&compact, w);
        assert!(compact.at("a1").is_none());
        assert!(compact.height < plan.height);
    }
    assert_eq!(MapState::default().mode, MapMode::Org);
}

#[test]
fn an_open_card_grows_in_place_and_no_branch_changes_sides() {
    let (lead, sessions) = room();
    for w in [370., 528.] {
        for make in [layout_org, layout] {
            let shut = make(&lead, &sessions, w);
            for open in 0..sessions.len() {
                let mut grown = sessions.clone();
                grown[open].grow = 180.;
                let plan = make(&lead, &grown, w);
                check(&plan, w);
                for (a, b) in plan.boxes.iter().zip(&shut.boxes) {
                    assert_eq!((&a.id, a.x, a.w), (&b.id, b.x, b.w));
                }
                let (a, b) = (
                    plan.at(&grown[open].id).unwrap(),
                    shut.at(&grown[open].id).unwrap(),
                );
                assert_eq!((a.y, a.h), (b.y, b.h + 180.));
            }
        }
    }
}

#[test]
fn a_note_travels_from_a_worker_through_its_peer_to_the_lead() {
    let (lead, sessions) = room();
    let plan = layout_org(&lead, &sessions, 528.);
    let route = plan.route("lead", "r1");
    let ends: Vec<_> = route.iter().map(|l| (&*l.from, &*l.to)).collect();
    assert_eq!(ends, [("lead", "s1"), ("s1", "r1")]);
    assert!(plan.route("lead", "nobody").is_empty());
}

#[test]
fn map_puts_sessions_under_the_lead_and_subagents_to_the_right() {
    let (lead, sessions) = room();
    let plan = layout(&lead, &sessions, 462.);
    let at = |id: &str| plan.at(id).unwrap().clone();
    assert_eq!((at("lead").x, at("lead").y), (0., 0.));
    for id in ["s1", "s2", "s3"] {
        assert_eq!(at(id).x, INDENT);
        // All handles on the right edge stand in one column.
        assert_eq!(at(id).x + at(id).w, at("lead").w);
    }
    for id in ["a1", "a2", "done", "r1", "r2"] {
        assert!(at(id).x > at("lead").w);
    }
    assert_eq!(at("g1").x, at("a1").x + NEST);
    assert!(at("g1").y > at("a1").y + at("a1").h && at("a2").y > at("g2").y + at("g2").h);
    // A session with subagents starts below everything in both columns.
    assert!(at("s1").y >= at("done").y + at("done").h + ROW_GAP);
    // One without goes right under the session before it, beside that one's subagents.
    assert_eq!(at("s2").y, at("s1").y + at("s1").h + ROW_GAP);
}

#[test]
fn map_sessions_without_subagents_fill_the_room_beside_the_leads() {
    let (lead, _) = room();
    let sessions = vec![
        node("idle1", 68., vec![]),
        node("idle2", 68., vec![]),
        node("busy", 68., vec![node("r1", 62., vec![])]),
    ];
    let plan = layout(&lead, &sessions, 524.);
    check(&plan, 524.);
    let at = |id: &str| plan.at(id).unwrap().clone();
    assert_eq!(at("idle1").y, at("lead").h + ROW_GAP);
    assert_eq!(at("idle2").y, at("idle1").y + 68. + ROW_GAP);
    assert!(at("busy").y >= at("done").y + at("done").h + ROW_GAP);
    assert_eq!(at("r1").y, at("busy").y);
}

#[test]
fn map_uses_the_whole_width_when_no_one_has_a_subagent() {
    let lead = node("lead", 68., vec![]);
    let sessions: Vec<Branch> = (0..8)
        .map(|i| node(&format!("s{i}"), 68., vec![]))
        .collect();
    let plan = layout(&lead, &sessions, 462.);
    check(&plan, 462.);
    assert_eq!(plan.at("lead").unwrap().w, 462.);
    assert_eq!(plan.at("s0").unwrap().w, 462. - INDENT);
    let alone = layout(&lead, &[], 462.);
    assert!(alone.links.is_empty());
    assert_eq!(alone.height, 68.);
}

#[test]
fn map_corners_are_rounded_and_keep_their_ends() {
    let path = rounded(&[[10., 20.], [10., 60.], [24., 60.]]);
    assert_eq!(path.first(), Some(&[10., 20.]));
    assert_eq!(path.last(), Some(&[24., 60.]));
    assert!(!path.contains(&[10., 60.]), "the corner is cut");
    assert_eq!(along(&path, 0.), [10., 20.]);
    assert_eq!(along(&path, 1.), [24., 60.]);
}
