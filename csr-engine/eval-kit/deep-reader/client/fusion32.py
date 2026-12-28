"""Request-local first pass built from lexical and MiniLM ranks for all phrasings."""
from collections import defaultdict
import numpy as np
from passage_reader import PassageReader

class FusedReader(PassageReader):
    def for_query(self, queries, vectors):
        """Bind one query to an already scoped index. No index or caller state is mutated."""
        from copy import copy
        bound = copy(self)
        matrix = np.asarray(vectors, dtype=np.float32)
        if (not 1 <= len(queries) <= 4 or not all(isinstance(s, str) and s.strip() for s in queries)
                or matrix.ndim != 2 or not 1 <= len(matrix) <= len(queries)
                or matrix.shape[1] != self._dimension or not np.isfinite(matrix).all()):
            raise ValueError("Invalid query variants or vectors")
        bound._queries = tuple(queries)
        bound._vectors = matrix.copy()
        return bound

    def first(self, query, page, pool, similarities):
        self._check_candidates(page)
        if len(page) != 5 or query != self._queries[0]:
            raise ValueError("Expected the bound original query and five primary IDs")
        if self._blocked(query, page):
            return list(page)
        sims = self._matrix @ self._vectors.T
        ranks = [self._lexical(phrase, 80) for phrase in self._queries]
        ranks.extend([[self._eligible_ids[i] for i in np.argsort(-column)[:200]]
                      for column in sims.T])
        scores = defaultdict(float)
        for rank in ranks:
            for pos, key in enumerate(rank):
                if key in self.eligible:
                    scores[key] += 1.0 / (24 + pos)
        # Python's stable ordering preserves first mention for ties.
        return self._extend(page, sorted(scores, key=scores.get, reverse=True))
