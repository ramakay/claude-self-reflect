"""Offline two-pass retrieval over caller-authorized, scrubbed passages."""
from collections import defaultdict
import re
import sqlite3

import numpy as np


_PAGE_SIZE = 5
_CANDIDATE_LIMIT = 125


def _normalize(text):
    return ' '.join(re.findall(r'\w+', text.lower()))


def _clip(text):
    encoded = text.encode()
    if len(encoded) <= 1600:
        return text
    return (encoded[:1100].decode(errors='ignore') + ' […omitted…] ' +
            encoded[-450:].decode(errors='ignore'))


class PassageReader:
    """Build a selector using only records already scoped and scrubbed by the caller.

    All primary IDs must be present in ``ids``. Only IDs in ``eligible`` may
    enter the supplementary candidate lists. ``vectors`` must align with ``ids``.
    The caller supplies query embeddings and validates the authority of every input;
    this class does not inspect transcripts, access a corpus, or call a model.
    """

    def __init__(self, ids, docs, sess, eligible, coords, roles, vectors):
        self.ids = list(ids)
        self.docs = docs
        self.sess = sess
        self.eligible = set(eligible)
        self.coords = coords
        self.roles = roles
        self._ids = set(self.ids)
        if len(self._ids) != len(self.ids):
            raise ValueError('ids must be unique')
        if not self.eligible <= self._ids:
            raise ValueError('eligible contains an unknown ID')
        if any(not self._ids <= mapping.keys() for mapping in (docs, sess, roles)):
            raise ValueError('docs, sess and roles must cover ids')
        matrix = np.asarray(vectors)
        if matrix.ndim != 2 or matrix.shape[0] != len(self.ids) or matrix.dtype != np.float32:
            raise ValueError('vectors must be a float32 matrix aligned with ids')
        self._dimension = matrix.shape[1]
        self._order = [j for j, key in enumerate(self.ids) if key in self.eligible]
        self._eligible_ids = [self.ids[j] for j in self._order]
        self._matrix = np.ascontiguousarray(matrix[self._order])
        self._db = sqlite3.connect(':memory:')
        try:
            self._db.execute('create virtual table msgs using fts5(content,k unindexed)')
            self._db.executemany('insert into msgs values(?,?)',
                                 ((self.docs[key], key) for key in self._eligible_ids))
        except Exception:
            self._db.close()
            raise

    def close(self):
        """Release the in-memory lexical index."""
        self._db.close()

    def _check_candidates(self, candidates):
        if len(candidates) < _PAGE_SIZE or len(candidates) != len(set(candidates)):
            raise ValueError('candidates must contain at least five distinct IDs')
        if any(key not in self._ids for key in candidates):
            raise ValueError('candidates contain an unknown ID')

    def _lexical(self, query, limit):
        terms = ' OR '.join('"' + word + '"' for word in
                            sorted(set(re.findall(r'[^\W_]+', query.lower()))))
        if not terms:
            return []
        return [key for key, in self._db.execute(
            'select k from msgs where msgs match ? order by rank limit ?', (terms, limit))]

    def _blocked(self, query, page):
        words = _normalize(query).split()
        if len(words) < 3:
            return True
        width = min(4, len(words))
        windows = [' ' + ' '.join(words[n:n + width]) + ' '
                   for n in range(len(words) - width + 1)]
        texts = [' ' + _normalize(self.docs[key]) + ' ' for key in page]
        return any(window in text for text in texts for window in windows)

    def _extend(self, seeds, candidates):
        picks = list(seeds)
        seen = {_normalize(self.docs[key]) for key in seeds}
        for key in candidates:
            text = _normalize(self.docs[key])
            if len(text) < 12 or text in seen:
                continue
            seen.add(text)
            picks.append(key)
            if len(picks) == _CANDIDATE_LIMIT:
                break
        return picks

    def first(self, query, page, pool, similarities):
        """Return the first-pass reader candidates in tested retrieval order."""
        page = list(page)
        self._check_candidates(page)
        if len(page) != _PAGE_SIZE:
            raise ValueError('page must contain five primary IDs')
        scores = np.asarray(similarities)
        if scores.ndim != 1 or len(scores) != len(self.ids):
            raise ValueError('similarities must align with ids')
        if self._blocked(query, page):
            return page

        lexical = self._lexical(query, 20)
        dense = [self.ids[self._order[j]]
                 for j in np.argsort(-scores[self._order])[:20]]
        scoped_pool = [key for key in pool if key in self.eligible]
        candidates = list(dict.fromkeys(lexical + dense + scoped_pool))
        return self._extend(page, candidates)

    def choose(self, candidates, indices):
        """Validate reader indices and fill to five with primary candidates."""
        self._check_candidates(candidates)
        if any(key not in self.eligible for key in candidates[_PAGE_SIZE:]):
            raise ValueError('candidates contain an unauthorized supplementary ID')
        valid = (type(indices) is list and len(indices) <= _PAGE_SIZE and
                 all(type(index) is int and 0 <= index < len(candidates) for index in indices) and
                 len(indices) == len(set(indices)))
        chosen = [candidates[index] for index in indices] if valid else []
        return list(dict.fromkeys(chosen + list(candidates[:_PAGE_SIZE])))[:_PAGE_SIZE]

    def second(self, queries, prior, selected, vectors):
        """Expand the reader's chosen seeds without recycling first-pass candidates.

        ``queries`` includes the original query and lexical alternates. ``vectors``
        contains the original and any available alternate embeddings, in order.
        """
        prior = list(prior)
        self._check_candidates(prior)
        if any(key not in self.eligible for key in prior[_PAGE_SIZE:]):
            raise ValueError('prior contains an unauthorized supplementary ID')
        if len(prior) == _PAGE_SIZE:
            return prior

        seeds = self.choose(prior, selected)
        query_vectors = np.asarray(vectors, dtype=np.float32)
        if (query_vectors.ndim != 2 or query_vectors.shape[1] != self._dimension or
                not 1 <= query_vectors.shape[0] <= len(queries)):
            raise ValueError('vectors must contain the original and available alternate embeddings')
        similarities = self._matrix @ np.ascontiguousarray(query_vectors).T
        ranks = [self._lexical(query, 80) for query in queries]
        ranks.extend([[self._eligible_ids[j] for j in np.argsort(-scores)[:200]]
                      for scores in similarities.T])
        semantic = [self._eligible_ids[j] for j in np.argsort(-similarities.mean(1))]
        ranks.append(semantic[:200])

        rrf = defaultdict(float)
        for ranking in ranks:
            for n, key in enumerate(ranking):
                rrf[key] += 1 / (24 + n)

        seed_sessions = list(dict.fromkeys(self.sess[key] for key in seeds))
        seed_coords = {sid: [] for sid in seed_sessions}
        for key in seeds:
            seed_coords[self.sess[key]].extend(self.coords.get(key, ()))
        local = defaultdict(list)
        nearest = []
        for key in semantic:
            sid = self.sess[key]
            if sid not in seed_coords:
                continue
            local[sid].append(key)
            gap = min((abs(a - b) for a in seed_coords[sid]
                       for b in self.coords.get(key, ())), default=99999)
            if gap <= 8:
                nearest.append((gap, key))

        prior_ids = set(prior)
        near = [key for gap, key in sorted(nearest, key=lambda item: item[0])
                if key not in prior_ids][:24]
        tails = {sid: [key for key in local[sid] if key not in prior_ids][:40]
                 for sid in seed_sessions}
        nearby = [tails[sid][j] for j in range(40) for sid in seed_sessions
                  if j < len(tails[sid])]
        broader = [key for key in sorted(rrf, key=rrf.get, reverse=True)
                   if key not in prior_ids]
        return self._extend(seeds, near + nearby[:48] + broader[:96] + nearby[48:])

    def records(self, candidates):
        """Return indexed, session-local, role-labelled and byte-clipped records."""
        self._check_candidates(candidates)
        if any(key not in self.eligible for key in candidates[_PAGE_SIZE:]):
            raise ValueError('candidates contain an unauthorized supplementary ID')
        index = {}
        return [[j, index.setdefault(self.sess[key], len(index)), self.roles[key],
                 _clip(self.docs[key])]
                for j, key in enumerate(candidates)]
