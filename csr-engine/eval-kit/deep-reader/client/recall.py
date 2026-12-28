"""Two-pass experimental passage selection. Caller supplies authorized readers.

No network, storage, model weights, or credentials are configured here. The
caller must scope and scrub the corpus and prompts before invoking this code.
Only use readers authorized to see those excerpts. Both callbacks take one
string (prompt plus JSON) and return a JSON array encoded as a string.
"""
import json
import random
import secrets
from pathlib import Path

MAX_RESPONSE_BYTES = 2048


def _parsed_indices(response, count):
    if not isinstance(response, str):
        return None
    try:
        if len(response.encode()) > MAX_RESPONSE_BYTES:
            return None
    except UnicodeEncodeError:
        return None
    text = response.strip()
    if text.startswith("```json\n") and text.endswith("\n```"):
        text = text[8:-4]
    try:
        items = json.loads(text)
    except (ValueError, RecursionError):
        return None
    if not isinstance(items, list) or len(items) > 5:
        return None
    if any(type(i) is not int or not 0 <= i < count for i in items):
        return None
    return items if len(set(items)) == len(items) else None


def indices(response, count):
    """Legacy parser, treating an invalid response as an empty selection."""
    return _parsed_indices(response, count) or []


def shuffled(records, order):
    if sorted(order) != list(range(len(records))):
        raise ValueError("Expected a permutation of the complete candidate list")
    threads = {}
    out = []
    for new_index, old_index in enumerate(order):
        _, thread, role, text = records[old_index]
        out.append([new_index, threads.setdefault(thread, len(threads)), role, text])
    return out


def _check_queries(queries):
    if not 1 <= len(queries) <= 4 or not all(isinstance(s, str) and s.strip() for s in queries):
        raise ValueError("Supply an original question and up to three nonempty rewrites")


def _ask(callback, prompt, query, records):
    task = [secrets.token_hex(6), query, records]
    suffix = json.dumps(task, ensure_ascii=False, separators=(",", ":"))
    instruction = Path(__file__).with_name(prompt).read_text(encoding="utf-8")
    try:
        answer = callback(instruction + "\n" + suffix)
    except (TimeoutError, ConnectionError):
        return None
    return _parsed_indices(answer, len(records))


def recall(selector, queries, page, pool, similarities, query_vectors,
           read_first, read_second, *, rng=None):
    """Return up to five source IDs, permitting several from the same thread.

    queries starts with the original and contains up to three rewrites.
    similarities holds original-query dot products in corpus order.
    query_vectors contains the original and available normalized query vectors.
    Provide a seeded local random generator for reproducible studies.
    """
    _check_queries(queries)
    rng = rng if rng is not None else random.SystemRandom()
    first = selector.first(queries[0], page, pool, similarities)
    if len(first) == 5:
        return first

    picked = _ask(read_first, "prompt19.txt", queries[0], selector.records(first)) or []
    second = selector.second(queries, first, picked, query_vectors)
    if len(second) == 5:
        return second
    order = list(range(len(second)))
    rng.shuffle(order)
    final = _ask(read_second, "prompt23.txt", queries[0], shuffled(selector.records(second), order)) or []
    return selector.choose(second, [order[i] for i in final])


def recall_ranked(selector, queries, ranked, similarities, query_vectors,
                  read_first, read_second, *, rng=None):
    """Run the two readers on authorized, ungrouped source IDs in rank order.

    The original first five IDs remain the fallback until the first reader
    supplies a valid response. Session diversity applies to its primary page;
    supplemental candidates remain governed by the selector's eligibility set.
    """
    _check_queries(queries)
    ranked = list(ranked)
    known_ids = set(selector.ids)
    if any(key not in known_ids for key in ranked):
        raise ValueError("ranked contains an unknown source ID")
    pristine = ranked[:5]
    page = []
    seen_sessions = set()
    for key in ranked:
        session = selector.sess[key]
        if session in seen_sessions:
            continue
        seen_sessions.add(session)
        page.append(key)
        if len(page) == 5:
            break
    if len(page) < 5:
        return pristine

    first = selector.first(queries[0], page, ranked, similarities)
    if len(first) == 5:
        return pristine
    try:
        picked = _ask(read_first, "prompt19.txt", queries[0], selector.records(first))
    except Exception:
        return pristine
    if picked is None:
        return pristine
    first_result = selector.choose(first, picked)

    try:
        second = selector.second(queries, first, picked, query_vectors)
        if len(second) == 5:
            return first_result
        rng = rng if rng is not None else random.SystemRandom()
        order = list(range(len(second)))
        rng.shuffle(order)
        final = _ask(read_second, "prompt23.txt", queries[0], shuffled(selector.records(second), order))
        if final is None:
            return first_result
        return selector.choose(second, [order[i] for i in final])
    except Exception:
        return first_result


def recall_with_original(selector, queries, ranked, similarities, query_vectors,
                         read_first, read_second, *, rng=None):
    """Return independent original and deep pages without mixing their budgets."""
    ranked = list(ranked)
    return {
        "original": ranked[:5],
        "deep": recall_ranked(selector, queries, ranked, similarities, query_vectors,
                              read_first, read_second, rng=rng),
    }
