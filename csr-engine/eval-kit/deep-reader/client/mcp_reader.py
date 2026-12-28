"""Strict opt-in deep recall for an existing CSR MCP tools/call result."""
from xml.etree.ElementTree import TreeBuilder
from xml.parsers import expat

from recall import recall_ranked

MAX_TEXT_BYTES = 512 * 1024
_MAX_ID_LENGTH = 512


class _InvalidResult(ValueError):
    pass


def _reject(*_args):
    raise _InvalidResult('unsupported or malformed CSR search markup')


def _search_xml(result):
    if type(result) is not dict or result.get('isError', False) is not False:
        _reject()
    content = result.get('content')
    if type(content) is not list or len(content) != 1:
        _reject()
    block = content[0]
    if type(block) is not dict or block.get('type') != 'text':
        _reject()
    text = block.get('text')
    if not isinstance(text, str) or len(text) > MAX_TEXT_BYTES:
        _reject()
    if len(text.encode('utf-8')) > MAX_TEXT_BYTES:
        _reject()
    start, end = text.find('<search>'), text.rfind('</search>')
    if start < 0 or end < start:
        _reject()
    end += len('</search>')
    # The formatter adds plain human-readable text outside the single XML frame.
    # A second frame or declaration outside it must not influence deep recall.
    if '<' in text[:start] or '<' in text[end:]:
        _reject()
    return text[start:end]


def _mask_terminal_escape(xml):
    # Expat rejects U+001B even inside CDATA. Only mask it in the opaque
    # excerpt body, never in element text, attributes, identifiers or markup.
    # The caller retains the original wire content. Excerpts are never
    # transported to the reader from here.
    if '\x1b' not in xml:
        return xml
    parts = []
    pos = 0
    while True:
        start = xml.find('<![CDATA[', pos)
        if start == -1:
            break
        end = xml.find(']]>', start + 9)
        if end == -1:
            _reject()
        parts.append(xml[pos:start + 9])
        body = xml[start + 9:end]
        if xml.endswith('<excerpt>', 0, start) and xml.startswith('</excerpt>', end + 3):
            body = body.replace('\x1b', '\ufffd')
        parts.append(body)
        pos = end
    parts.append(xml[pos:])
    return ''.join(parts)



def _parse_xml(xml):
    """Parse one bounded frame, treating CDATA excerpts as opaque text."""
    builder = TreeBuilder()
    parser = expat.ParserCreate()
    path = []
    in_cdata = False
    excerpt_sections = 0
    nodes = 0

    def start(tag, attrs):
        nonlocal nodes, excerpt_sections
        nodes += 1
        if nodes > 200 or len(path) >= 8 or (path and path[-1] == 'excerpt'):
            _reject()
        path.append(tag)
        if tag == 'excerpt':
            excerpt_sections = 0
        builder.start(tag, attrs)

    def end(tag):
        if tag == 'excerpt' and excerpt_sections != 1:
            _reject()
        path.pop()
        builder.end(tag)

    def data(text):
        if path and path[-1] == 'excerpt':
            if not in_cdata:
                _reject()
            # The original MCP response still holds the excerpt; no reader gets
            # wire text. The caller's own scoped and scrubbed selector supplies it.
            return
        builder.data(text)

    def cdata_start():
        nonlocal in_cdata, excerpt_sections
        if not path or path[-1] != 'excerpt' or excerpt_sections:
            _reject()
        excerpt_sections += 1
        in_cdata = True

    def cdata_end():
        nonlocal in_cdata
        in_cdata = False

    parser.StartElementHandler = start
    parser.EndElementHandler = end
    parser.CharacterDataHandler = data
    parser.StartCdataSectionHandler = cdata_start
    parser.EndCdataSectionHandler = cdata_end
    parser.StartDoctypeDeclHandler = _reject
    parser.EntityDeclHandler = _reject
    parser.ExternalEntityRefHandler = _reject
    parser.SkippedEntityHandler = _reject
    parser.ProcessingInstructionHandler = _reject
    parser.CommentHandler = _reject
    parser.XmlDeclHandler = _reject
    parser.SetParamEntityParsing(expat.XML_PARAM_ENTITY_PARSING_NEVER)
    parser.Parse(_mask_terminal_escape(xml), True)
    return builder.close()


def _children(node, allowed, required=()):
    if node.text and node.text.strip():
        _reject()
    children = {}
    for child in node:
        if child.tag not in allowed or child.tag in children or (child.tail and child.tail.strip()):
            _reject()
        children[child.tag] = child
    if any(tag not in children for tag in required):
        _reject()
    return children


def _leaf(node):
    if node.attrib or len(node):
        _reject()
    return node.text or ''


def _identifier(node):
    value = _leaf(node)
    if not value or len(value) > _MAX_ID_LENGTH or any(ch.isspace() or not ch.isprintable() for ch in value):
        _reject()
    return value


def _ranked_ids(result):
    root = _parse_xml(_search_xml(result))
    if root.tag != 'search' or root.attrib or (root.text and root.text.strip()):
        _reject()
    sections = {}
    for child in root:
        if child.tail and child.tail.strip():
            _reject()
        if child.tag in ('note', 'recall_hint'):
            _leaf(child)
        elif child.tag in ('summary', 'meta', 'results') and child.tag not in sections:
            sections[child.tag] = child
        else:
            _reject()
    if 'results' not in sections:
        _reject()
    if 'summary' in sections:
        summary = sections['summary']
        if summary.attrib.get('count') != '5' or set(summary.attrib) - {'count', 'relevance', 'top-score', 'rank1-score', 'margin', 'ce-top', 'ce-margin', 'ce-median'}:
            _reject()
        for child in _children(summary, {'preview', 'caveat', 'confidence'}).values():
            _leaf(child)
    if 'meta' in sections:
        meta = sections['meta']
        if meta.attrib:
            _reject()
        fields = _children(meta, {'q', 'scope', 'count', 'range', 'perf', 'weak-matches', 'same-text-collapsed', 'pagination', 'order'}, {'count'})
        if _leaf(fields['count']) != '5':
            _reject()
        for name, field in fields.items():
            if name == 'perf':
                if field.attrib:
                    _reject()
                for item in _children(field, {'ttl', 'emb', 'srch', 'cols'}).values():
                    _leaf(item)
            else:
                _leaf(field)

    results = sections['results']
    if results.attrib or len(results) != 5 or (results.text and results.text.strip()):
        _reject()
    pairs = []
    for rank, item in enumerate(results, 1):
        if item.tag != 'r' or item.attrib != {'rank': str(rank)} or (item.tail and item.tail.strip()):
            _reject()
        fields = _children(item, {'s', 'p', 't', 'excerpt', 'cid', 'id', 'resolution', 'tier', 'trust', 'relevance'},
                           {'excerpt', 'cid', 'id'})
        for field in fields.values():
            _leaf(field)
        pairs.append((_identifier(fields['id']), _identifier(fields['cid'])))
    if len({key for key, _ in pairs}) != 5:
        _reject()
    return pairs


def _ready(selector, pairs, queries, similarities, query_vectors, read_first, read_second):
    if selector is None or not callable(read_first) or not callable(read_second):
        return False
    if not isinstance(queries, (list, tuple)) or not 1 <= len(queries) <= 4:
        return False
    if not all(isinstance(query, str) and query.strip() for query in queries):
        return False

    import numpy as np

    known = set(selector.ids)
    if any(key not in known or selector.sess.get(key) != cid for key, cid in pairs):
        return False
    scores = np.asarray(similarities)
    vectors = np.asarray(query_vectors)
    return (scores.shape == (len(selector.ids),) and np.isrealobj(scores) and
            np.isfinite(scores).all() and vectors.ndim == 2 and
            1 <= vectors.shape[0] <= len(queries) and
            vectors.shape[1] == selector._dimension and np.isrealobj(vectors) and
            np.isfinite(vectors.astype(np.float32)).all())


def read_mcp_result(result, selector=None, queries=None, similarities=None,
                    query_vectors=None, read_first=None, read_second=None,
                    *, enabled=False, rng=None):
    """Return unchanged raw result and separate original/deep ID lists.

    Deep recall requires explicit ``enabled=True``. The caller must independently
    scope and scrub every record, query, similarity/embedding and reader callback.
    ``selector`` must be their authorized PassageReader, with wire IDs and
    conversation IDs bound to its local records. Search excerpts never supply the
    selector's corpus, and there is no secondary diagnostic retrieval pool.

    Disabled or malformed results have no parsed ID lists. Valid wire results
    return the original IDs for both lists if deep recall is unavailable or fails.
    """
    output = {'raw': result, 'original': None, 'deep': None}
    if enabled is not True:
        return output
    try:
        pairs = _ranked_ids(result)
    except (ValueError, UnicodeError, expat.ExpatError):
        return output
    ranked = [key for key, _ in pairs]
    output['original'] = ranked
    output['deep'] = list(ranked)
    try:
        if not _ready(selector, pairs, queries, similarities, query_vectors, read_first, read_second):
            return output
        output['deep'] = recall_ranked(selector, queries, ranked, similarities, query_vectors,
                                       read_first, read_second, rng=rng)
    except Exception:
        return output
    return output
