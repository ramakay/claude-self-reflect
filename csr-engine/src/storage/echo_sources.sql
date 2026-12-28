-- ?1: JSON array of bounded FTS rowids
-- ?2: JSON array of allowed project-family names, or SQL NULL for all projects
SELECT c.rowid, c.id, c.conversation_id, c.project_name, c.timestamp, c.content,
       c.message_count, c.summary, c.is_sidechain, c.seq
FROM chunks c
CROSS JOIN chunk_provenance p ON p.chunk_id = c.id
CROSS JOIN chunk_spans s ON s.chunk_id = c.id
CROSS JOIN provenance_events e
  ON e.event_id = s.event_id AND e.conversation_id = c.conversation_id
WHERE c.rowid IN (SELECT value FROM json_each(?1))
  AND p.author = 'assistant' AND p.source_conv_id = c.conversation_id
  AND e.channel IN ('assistant_message', 'codex_assistant')
  AND e.receipt_kind = 'jsonl'
  AND (?2 IS NULL OR c.project_name IN (SELECT value FROM json_each(?2)))
  AND length(c.content) = s.end_char - s.start_char
  AND c.is_sidechain = 0
  AND julianday(c.timestamp) IS NOT NULL
  AND (SELECT COUNT(*) FROM chunk_spans a WHERE a.chunk_id = c.id) = 1
