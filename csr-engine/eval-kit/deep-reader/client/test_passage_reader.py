import sqlite3
import unittest
from collections import defaultdict
import re

import numpy as np
from passage_reader import PassageReader


def norm(text):
    return ' '.join(re.findall(r'\w+', text.lower()))


class PassageReaderTest(unittest.TestCase):
    def setUp(self):
        self.page = [f'p{i}' for i in range(5)]
        self.ids = self.page + ['private', 'short', 'duplicate'] + [f'c{i}' for i in range(240)]
        self.docs = {key: f'unique record {key} with substantive details of work' for key in self.ids}
        self.docs['p0'] = 'é' * 1000
        self.docs['p1'] = 'original primary includes a special boundary marker with words'
        self.docs['short'] = 'short'
        self.docs['duplicate'] = self.docs['c0']
        self.docs['private'] = 'timeout retry issue and semaphore scheduling detail'
        for j in range(0, 240, 3):
            self.docs[f'c{j}'] += ' timeout retry semaphore'
        self.docs['duplicate'] = self.docs['c0']
        self.sess = {key: f's{j % 9}' for j, key in enumerate(self.ids)}
        self.coords = {key: [2 * j, 2 * j + 1] for j, key in enumerate(self.ids)}
        del self.coords['p0']
        self.roles = {key: 'assistant' if key.startswith('c') else 'user' for key in self.ids}
        self.eligible = set(self.ids[6:])
        rng = np.random.default_rng(37)
        self.vectors = rng.standard_normal((len(self.ids), 6)).astype('float32')
        self.questions = ['timeout retry issue and semaphore scheduling', 'substantive work detail', 'queue delayed']
        self.qvec = rng.standard_normal((2, 6)).astype('float32')
        self.sims = self.qvec[0] @ self.vectors.T
        self.reader = PassageReader(self.ids, self.docs, self.sess, self.eligible,
                                    self.coords, self.roles, self.vectors)
        self.addCleanup(self.reader.close)
        self.db = sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.execute('create virtual table msgs using fts5(content,k unindexed)')
        self.ordered = [key for key in self.ids if key in self.eligible]
        self.db.executemany('insert into msgs values(?,?)', ((self.docs[k], k) for k in self.ordered))

    def lex(self, query, limit):
        terms = ' OR '.join('"' + t + '"' for t in sorted(set(re.findall(r'[^\W_]+', query.lower()))))
        return [key for key, in self.db.execute(
            f'select k from msgs where msgs match ? order by rank limit {limit}', (terms,))]

    def append_reference(self, seeds, alternatives):
        group = list(seeds)
        seen = {norm(self.docs[key]) for key in group}
        for key in alternatives:
            text = norm(self.docs[key])
            if len(text) < 12 or text in seen:
                continue
            seen.add(text)
            group.append(key)
            if len(group) == 125:
                break
        return group

    def first_reference(self, pool):
        order = [j for j, key in enumerate(self.ids) if key in self.eligible]
        lex = self.lex(self.questions[0], 20)
        dense = [self.ids[order[j]] for j in np.argsort(-self.sims[order])[:20]]
        scoped = [key for key in pool if key in self.eligible]
        return self.append_reference(self.page, list(dict.fromkeys(lex + dense + scoped)))

    def second_reference(self, prior, selected):
        seeds = list(dict.fromkeys([prior[i] for i in selected] + prior[:5]))[:5]
        order = [j for j, key in enumerate(self.ids) if key in self.eligible]
        sim = np.ascontiguousarray(self.vectors[order]) @ self.qvec.T
        ranks = [self.lex(query, 80) for query in self.questions]
        ranks.extend([[self.ordered[j] for j in np.argsort(-v)[:200]] for v in sim.T])
        semantic = [self.ordered[j] for j in np.argsort(-sim.mean(1))]
        ranks.append(semantic[:200])
        rrf = defaultdict(float)
        for ls in ranks:
            for n, key in enumerate(ls):
                rrf[key] += 1 / (24 + n)
        local, nearest = defaultdict(list), []
        for key in semantic:
            local[self.sess[key]].append(key)
            gap = min((abs(a-b) for h in seeds if self.sess[h] == self.sess[key]
                       for a in self.coords.get(h, []) for b in self.coords.get(key, [])), default=99999)
            if gap <= 8:
                nearest.append((gap, key))
        prior_ids = set(prior)
        near = [key for gap, key in sorted(nearest, key=lambda entry: entry[0]) if key not in prior_ids][:24]
        sid = list(dict.fromkeys(self.sess[key] for key in seeds))
        tails = {s: [key for key in local[s] if key not in prior_ids][:40] for s in sid}
        nearby = [tails[s][j] for j in range(40) for s in sid if j < len(tails[s])]
        broader = [key for key in sorted(rrf, key=rrf.get, reverse=True) if key not in prior_ids]
        return self.append_reference(seeds, near + nearby[:48] + broader[:96] + nearby[48:])

    def test_first_and_second_parity(self):
        pool = ['private', 'short', 'duplicate', 'c0', 'c200', 'c201']
        first = self.reader.first(self.questions[0], self.page, pool, self.sims)
        self.assertEqual(first, self.first_reference(pool))
        self.assertNotIn('private', first)
        self.assertNotIn('short', first)
        self.assertFalse('duplicate' in first and 'c0' in first)
        selected = [len(first) - 1, 2, 0]
        second = self.reader.second(self.questions, first, selected, self.qvec)
        self.assertEqual(second, self.second_reference(first, selected))
        self.assertEqual(len(second), 125)
        self.assertEqual(len(set(second)), len(second))
        self.assertFalse(set(second[5:]) & set(first))
        self.assertTrue(set(second[5:]) <= self.eligible)
        self.assertEqual(self.reader.second(self.questions, first, [True], self.qvec),
                         self.second_reference(first, []))

    def test_lock_cap_and_selection_validation(self):
        for query in ('special boundary marker with words', 'too short', '...'):
            self.assertEqual(self.reader.first(query, self.page, self.ids, self.sims), self.page)
        self.assertEqual(self.reader.second([], self.page, None, None), self.page)
        first = self.reader.first(self.questions[0], self.page, self.ids, self.sims)
        self.assertEqual(len(first), 125)
        for selected in (None, [], [True], [-1], [len(first)], [2, 2], list(range(6)), (2,)):
            self.assertEqual(self.reader.choose(first, selected), self.page)
        self.assertEqual(self.reader.choose(first, [5, 1]), [first[5], first[1], first[0], first[2], first[3]])

    def test_records_and_scope(self):
        first = self.reader.first(self.questions[0], self.page, ['c0'], self.sims)
        records = self.reader.records(first)
        self.assertEqual(records[0], [0, 0, 'user', 'é' * 550 + ' […omitted…] ' + 'é' * 225])
        self.assertEqual(records[:5][4][:3], [4, 4, 'user'])
        self.assertEqual(records[5][0], 5)
        self.assertEqual(records[5][2], self.roles[first[5]])
        for action in (lambda: self.reader.records(self.page + ['private']),
                       lambda: self.reader.choose(self.page + ['private'], [5]),
                       lambda: self.reader.second(self.questions, self.page + ['private'], [], self.qvec)):
            with self.assertRaises(ValueError):
                action()


if __name__ == '__main__':
    unittest.main()
