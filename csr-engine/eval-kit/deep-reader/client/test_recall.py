import json
import random
import unittest

import numpy as np
from passage_reader import PassageReader
from recall import indices, recall, recall_ranked, recall_with_original


class RecallRankedTest(unittest.TestCase):
    def setUp(self):
        self.ranked = ['a0', 'a1', 'a2', 'b0', 'c0', 'd0', 'e0']
        self.raw = self.ranked[:5]
        self.page = ['a0', 'b0', 'c0', 'd0', 'e0']
        supplementary = [f'x{i}' for i in range(90)]
        self.ids = self.ranked + supplementary + ['foreign-user']
        self.docs = {key: f'{key} contains independent coding conversation work details' for key in self.ids}
        self.docs['e0'] += ' special guard phrase present'
        self.sessions = {key: key[0] for key in self.ranked}
        self.sessions.update({key: f'other{j % 7}' for j, key in enumerate(supplementary)})
        self.sessions['foreign-user'] = 'other7'
        roles = {key: 'assistant' if key in supplementary else 'user' for key in self.ids}
        coords = {key: [j] for j, key in enumerate(self.ids)}
        vectors = np.random.default_rng(11).standard_normal((len(self.ids), 4)).astype('float32')
        self.query_vectors = np.random.default_rng(12).standard_normal((1, 4)).astype('float32')
        self.similarities = self.query_vectors[0] @ vectors.T
        self.reader = PassageReader(self.ids, self.docs, self.sessions, set(supplementary), coords, roles, vectors)
        self.addCleanup(self.reader.close)
        self.queries = ['diagnose socket timeout failure']
        self.unexpected_calls = []

    def tearDown(self):
        self.assertEqual(self.unexpected_calls, [])

    def fail_if_called(self, payload):
        self.unexpected_calls.append(payload)
        self.fail('reader callback must not be called')

    def payload(self, prompt):
        _, query, records = json.loads(prompt.rsplit('\n', 1)[1])
        self.assertEqual(query, self.queries[0])
        keys = [text.split()[0] for _, _, _, text in records]
        return keys

    def run_ranked(self, first, second, *, ranked=None, queries=None):
        return recall_ranked(self.reader, self.queries if queries is None else queries,
                             self.ranked if ranked is None else ranked, self.similarities,
                             self.query_vectors, first, second, rng=random.Random(42))

    def verify_first(self, prompt):
        keys = self.payload(prompt)
        self.assertEqual(keys[:5], self.page)
        # Authorized ranked user messages can be primary. Other user messages
        # cannot be promoted through supplemental expansion.
        self.assertTrue(all(key.startswith('x') for key in keys[5:]))
        self.assertNotIn('a1', keys)
        self.assertNotIn('a2', keys)
        self.assertNotIn('foreign-user', keys)
        return keys

    def test_guard_and_short_ranked_preserve_raw_without_callbacks(self):
        guarded = self.run_ranked(self.fail_if_called, self.fail_if_called,
                                  queries=['special guard phrase present'])
        self.assertEqual(guarded, self.raw)
        for ranked in (self.ranked[:6], self.ranked[:3], [], ['a0', 'a0']):
            self.assertEqual(self.run_ranked(self.fail_if_called, self.fail_if_called, ranked=ranked), ranked[:5])

    def test_malformed_first_and_timeout_preserve_raw(self):
        for response in ('not JSON', '[true]', '[1,1]', '[999]', '[1,2,3,4,5,6]', None, '\ud800'):
            def first(prompt):
                self.verify_first(prompt)
                return response
            self.assertEqual(self.run_ranked(first, self.fail_if_called), self.raw)

        def timeout(prompt):
            self.verify_first(prompt)
            raise TimeoutError('callback timed out')
        self.assertEqual(self.run_ranked(timeout, self.fail_if_called), self.raw)

    def test_valid_empty_differs_from_malformed_and_second_failure_falls_back(self):
        calls = []
        def second(prompt):
            calls.append(self.payload(prompt))
            raise ConnectionError('callback unavailable')
        self.assertEqual(self.run_ranked(lambda prompt: '[]', second), self.page)
        self.assertEqual(len(calls), 1)
        self.assertNotIn('a1', calls[0])
        self.assertNotIn('a2', calls[0])

        selected = []
        def first(prompt):
            keys = self.verify_first(prompt)
            selected.extend([keys[6], keys[2], keys[0]])
            return '[6,2,0]'
        result = self.run_ranked(first, lambda prompt: '[999]')
        self.assertEqual(result, selected + ['b0', 'd0'])
        self.assertNotEqual(result, self.raw)

    def test_success_selection_order_and_separate_original_budget(self):
        first_keys, second_keys = [], []
        def first(prompt):
            keys = self.verify_first(prompt)
            first_keys.extend(keys)
            return '[6,2,0]'
        def second(prompt):
            keys = self.payload(prompt)
            self.assertTrue(set(keys) <= (set(self.page) | self.reader.eligible))
            # Select two actual supplemental passages by shuffled index, in
            # reverse order, followed by a prior primary explicitly.
            picks = [key for key in keys if key not in first_keys][:2][::-1] + ['a0']
            second_keys.extend(picks)
            return json.dumps([keys.index(key) for key in picks])
        result = recall_with_original(self.reader, self.queries, iter(self.ranked), self.similarities,
                                      self.query_vectors, first, second, rng=random.Random(42))
        self.assertEqual(result['original'], self.raw)
        self.assertEqual(result['deep'], second_keys + [first_keys[6], first_keys[2]])
        self.assertNotEqual(result['deep'], result['original'])
        self.assertEqual(self.ranked, ['a0', 'a1', 'a2', 'b0', 'c0', 'd0', 'e0'])

    def test_legacy_malformed_first_still_continues(self):
        calls = []
        def second(prompt):
            calls.append(prompt)
            return '[]'
        result = recall(self.reader, self.queries, self.page, self.ranked, self.similarities,
                        self.query_vectors, lambda prompt: 'malformed', second, rng=random.Random(1))
        self.assertEqual(result, self.page)
        self.assertEqual(len(calls), 1)
        self.assertEqual(indices('malformed', 10), [])
        self.assertEqual(indices('[]', 10), [])


if __name__ == '__main__':
    unittest.main()
