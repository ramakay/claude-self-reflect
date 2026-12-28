import copy
import json
import random
import unittest
from unittest.mock import patch

import numpy as np
from mcp_reader import MAX_TEXT_BYTES, read_mcp_result
from passage_reader import PassageReader


def wire_row(rank, key, cid):
    return (f'<r rank="{rank}"><s>0.800</s><p>synthetic-project</p><t>today</t>'
            '<excerpt><![CDATA[UNSCRUBBED WIRE SENTINEL <id>fake</id> '
            '<!DOCTYPE html> <search></search>]]></excerpt>'
            f'<cid>{cid}</cid><id>{key}</id><resolution>checked</resolution></r>')


def wire_result(rows=None):
    if rows is None:
        rows = [wire_row(i, f'p{i}', f's{i}') for i in range(1, 6)]
    text = ('🎯 RESULTS: 5 matches (high relevance, top score: 0.800)\n'
            '⚡ PERFORMANCE: 7ms (1 collection searched)\n\n<search>\n'
            '<summary count="5" relevance="high" top-score="0.800">'
            '<preview>test &amp; check</preview></summary>\n'
            '<meta><q>connection socket investigation</q><scope>all</scope><count>5</count>'
            '<range>0.800-0.800</range><perf><ttl>7</ttl><emb>2</emb><srch>5</srch>'
            '<cols>1</cols></perf></meta>\n<results>' + '\n'.join(rows) +
            '</results>\n<note>deep reader independent</note>\n</search>\n\nPlain text footer')
    return {'content': [{'type': 'text', 'text': text}], 'isError': False}


def extended_wire_result():
    result = wire_result()
    text = result['content'][0]['text']
    text = text.replace('top-score="0.800">', 'top-score="0.800" rank1-score="0.800" '
                        'margin="0.012" ce-top="1.20" ce-margin="0.25" ce-median="0.49">')
    text = text.replace('</preview></summary>', '</preview><caveat>synthetic uncertainty</caveat></summary>'
                        '<recall_hint>independent synthetic hint</recall_hint>')
    text = text.replace('<range>0.800-0.800</range>', '<range>0.800-0.800</range>'
                        '<order>reranked</order><weak-matches>1</weak-matches>'
                        '<same-text-collapsed>2</same-text-collapsed><pagination>none</pagination>')
    text = text.replace('</t><excerpt>', '</t><tier>primary</tier><trust>verified</trust>'
                        '<relevance>high</relevance><excerpt>')
    result['content'][0]['text'] = text
    return result


class McpReaderTest(unittest.TestCase):
    def setUp(self):
        self.primary = [f'p{i}' for i in range(1, 6)]
        supplementary = [f'x{i}' for i in range(80)]
        self.ids = self.primary + ['unauthorized-primary'] + supplementary
        self.docs = {key: f'{key} scrubbed implementation detail from coding conversation' for key in self.ids}
        self.sess = {key: f's{i}' for i, key in enumerate(self.primary, 1)}
        self.sess.update({key: f't{i % 8}' for i, key in enumerate(supplementary)})
        self.sess['unauthorized-primary'] = 'other'
        self.roles = {key: 'assistant' if key in supplementary else 'user' for key in self.ids}
        coords = {key: [i] for i, key in enumerate(self.ids)}
        rng = np.random.default_rng(3)
        vectors = rng.standard_normal((len(self.ids), 5)).astype(np.float32)
        self.qv = rng.standard_normal((1, 5)).astype(np.float32)
        self.sims = self.qv[0] @ vectors.T
        self.sims[self.ids.index('unauthorized-primary')] = 999
        self.queries = ['connection socket investigation']
        self.reader = PassageReader(self.ids, self.docs, self.sess, set(supplementary), coords, self.roles, vectors)
        self.addCleanup(self.reader.close)
        self.unexpected = []

    def tearDown(self):
        self.assertEqual(self.unexpected, [])

    def unexpected_callback(self, payload):
        self.unexpected.append(payload)
        raise AssertionError('unexpected callback')

    def run_read(self, result, **changes):
        kwargs = {'selector': self.reader, 'queries': self.queries, 'similarities': self.sims,
                  'query_vectors': self.qv, 'read_first': self.unexpected_callback,
                  'read_second': self.unexpected_callback, 'enabled': True,
                  'rng': random.Random(5)}
        kwargs.update(changes)
        return read_mcp_result(result, **kwargs)

    def assert_fallback(self, result, **changes):
        before = copy.deepcopy(result)
        output = self.run_read(result, **changes)
        self.assertIs(output['raw'], result)
        self.assertEqual(result, before)
        self.assertEqual(output['original'], self.primary)
        self.assertEqual(output['deep'], self.primary)

    def test_disabled_never_parses_or_calls(self):
        with patch('mcp_reader._ranked_ids', side_effect=AssertionError('parsing was attempted')):
            arbitrary = object()
            self.assertEqual(read_mcp_result(arbitrary), {'raw': arbitrary, 'original': None, 'deep': None})
            self.assertEqual(self.run_read(arbitrary, enabled=1), {'raw': arbitrary, 'original': None, 'deep': None})

    def test_malformed_result_never_calls(self):
        base = wire_result()
        text = base['content'][0]['text']
        replacements = [
            ('<r rank="2">', '<r rank="1">'),
            ('<id>p2</id>', '<id>p1</id>'),
            ('<cid>s2</cid>', ''),
            ('<id>p2</id>', '<id>p2</id><id>extra</id>'),
            ('<count>5</count>', '<count>4</count>'),
            ('<results>', '<results><extra/>'),
            ('<search>\n<summary', '<search>\n<?processing evil?><summary'),
            ('<search>\n<summary', '<!DOCTYPE search [<!ENTITY bomb "value">]><search>\n<summary'),
            ('<search>\n<summary', '<search>\n<!DOCTYPE search><summary'),
            ('<![CDATA[UNSCRUBBED', 'UNSCRUBBED'),
            ('<!DOCTYPE html> <search>', ']]><![CDATA[ <search>'),
            ('</search>\n\nPlain text footer', '</search>\n<search></search>'),
            ('Plain text footer', '<!DOCTYPE search>'),
        ]
        malformed = [{'content': [{'type': 'text', 'text': text.replace(a, b, 1)}]} for a, b in replacements]
        malformed.extend([
            wire_result([wire_row(i, f'p{i}', f's{i}') for i in range(1, 5)]),
            wire_result([wire_row(i, f'p{i}', f's{i}') for i in range(1, 7)]),
            {'content': [{'type': 'text', 'text': 'x' * (MAX_TEXT_BYTES + 1)}]},
            {'content': [{'type': 'text', 'text': '\ud800'}]},
            {'content': [{'type': 'image', 'text': text}]},
            {'content': base['content'] * 2},
            {**base, 'isError': True},
        ])
        for result in malformed:
            with self.subTest(result_index=malformed.index(result)):
                output = self.run_read(result)
                self.assertIs(output['raw'], result)
                self.assertIsNone(output['original'])
                self.assertIsNone(output['deep'])

    def test_missing_scope_and_vectors_fall_back_before_callbacks(self):
        result = wire_result()
        self.assert_fallback(result, selector=None)
        self.assert_fallback(result, queries=[])
        self.assert_fallback(result, similarities=self.sims[:3])
        self.assert_fallback(result, query_vectors=self.qv[:, :2])
        self.assert_fallback(result, query_vectors=np.full_like(self.qv, np.nan))
        self.assert_fallback(result, read_second=None)
        mismatch = wire_result()
        mismatch['content'][0]['text'] = mismatch['content'][0]['text'].replace('<cid>s2</cid>', '<cid>wrong</cid>')
        self.assert_fallback(mismatch)
        unknown = wire_result()
        unknown['content'][0]['text'] = unknown['content'][0]['text'].replace('<id>p2</id>', '<id>missing</id>')
        parsed = self.run_read(unknown)
        self.assertEqual(parsed['original'], ['p1', 'missing', 'p3', 'p4', 'p5'])
        self.assertEqual(parsed['deep'], parsed['original'])

    def test_extended_wire_fields_with_unavailable_selector(self):
        self.assert_fallback(extended_wire_result(), selector=None)

    def test_opaque_wire_and_successful_separate_results(self):
        result = extended_wire_result()
        before = copy.deepcopy(result)
        first_records, second_picks = [], []

        def keys_for(prompt):
            self.assertNotIn('UNSCRUBBED WIRE SENTINEL', prompt)
            _, query, records = json.loads(prompt.rsplit('\n', 1)[-1])
            self.assertEqual(query, self.queries[0])
            keys = [record[3].split()[0] for record in records]
            self.assertNotIn('unauthorized-primary', keys)
            return keys

        def first(prompt):
            keys = keys_for(prompt)
            first_records.extend(keys)
            self.assertEqual(keys[:5], self.primary)
            return '[6,2]'

        def second(prompt):
            keys = keys_for(prompt)
            picked = next(key for key in keys if key not in first_records)
            second_picks.append(picked)
            return json.dumps([keys.index(picked)])

        output = self.run_read(result, read_first=first, read_second=second)
        self.assertIs(output['raw'], result)
        self.assertEqual(result, before)
        self.assertEqual(output['original'], self.primary)
        self.assertEqual(output['deep'], second_picks + [first_records[6], 'p3', 'p1', 'p2'])
        self.assertNotEqual(output['deep'], output['original'])

    def test_reader_failure_preserves_original(self):
        self.assert_fallback(wire_result(), read_first=lambda _: 'invalid')
        result = wire_result()
        picked = []
        def first(prompt):
            keys = [record[3].split()[0] for record in json.loads(prompt.rsplit('\n', 1)[-1])[2]]
            picked.append(keys[5])
            return '[5]'
        def second(_prompt):
            raise TimeoutError('synthetic timeout')
        output = self.run_read(result, read_first=first, read_second=second)
        self.assertEqual(output['original'], self.primary)
        self.assertEqual(output['deep'], picked + self.primary[:4])




class TerminalEscapeTest(unittest.TestCase):
    def test_opaque_ansi_excerpt_does_not_modify_raw_result(self):
        from mcp_reader import _ranked_ids
        r = wire_result()
        raw = r['content'][0]['text'].replace('UNSCRUBBED', '\x1b[31mred\x1b[0m')
        r['content'][0]['text'] = raw
        self.assertEqual(_ranked_ids(r), [(f'p{i}', f's{i}') for i in range(1, 6)])
        self.assertEqual(r['content'][0]['text'], raw)

    def test_esc_in_source_binding_remains_invalid(self):
        from xml.parsers import expat
        from mcp_reader import _ranked_ids
        r = wire_result()
        r['content'][0]['text'] = r['content'][0]['text'].replace('<id>p2', '<id>\x1bp2')
        with self.assertRaises((ValueError, expat.ExpatError)):
            _ranked_ids(r)



if __name__ == '__main__':
    unittest.main()
