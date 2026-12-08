---
title: Search Strategies
---

<span id="natural-language-works-best"></span>

## Queries to try

Try “How did we handle rate limiting?” or search for an exact identifier such as `token_bucket`.

## Right Tool for the Job

| Scenario | Tool |
|----------|------|
| "How did we fix X?" | `csr_reflect_on_past` |
| "Did we discuss X?" | `csr_quick_check` |
| "What happened this week?" | `get_recent_work` |
| "What changed in config.yaml?" | `csr_search_by_file` |
| "Security patterns across projects" | `csr_search_by_concept` |

## Tips

- **Try a symptom and operation**: “Docker container OOM during build”.
- **Try an outcome**: “how we decided between JWT and sessions”.
- **Cross-project**: `project: "all"` when solutions might exist anywhere
- **File search**: When you remember the file, not the conversation

## Understanding Scores

| Score | Meaning |
|-------|---------|
| 0.85 and above | Baseline high-similarity label |
| 0.45 to below 0.62 | Weak overlap in quick-check |
| Below 0.45 | Quick-check can abstain |
| 0.30 | Default configurable vector candidate cutoff for recall |

## Poor Results?

1. Rephrase with different words
2. Try `csr_search_by_file` when you remember a file path.
3. Check status: `csr-engine status`
