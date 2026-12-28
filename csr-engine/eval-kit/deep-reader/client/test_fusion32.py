import unittest
import numpy as np
from fusion32 import FusedReader

class FusedTests(unittest.TestCase):
    def setUp(self):
        ids = list(map(str,range(250)))
        docs = {k:'Detailed passage about event number ' + k for k in ids}
        docs['249'] = 'Account selection and answer about falcon'
        docs['248'] = 'Hidden user entry with falcon'
        v = np.zeros((250,2),dtype=np.float32)
        v[:240,0]=1
        v[249,1]=1
        v[248,1]=2
        self.s=FusedReader(ids,docs,{k:k for k in ids},set(ids[5:])-{'248'}, {}, {k:'assistant'for k in ids},v)
        self.v=v
        self.q='Which answer identifies the method'
        self.primary=ids[:5]
    def tearDown(self):
        self.s.close()
    def test_variant_retrieval(self):
        bound=self.s.for_query([self.q,'falcon'],np.eye(2))
        first=bound.first(self.q,self.primary,[],self.v[:,0])
        self.assertEqual(first[:5],self.primary)
        self.assertIn('249',first[:10])
        self.assertNotIn('248',first)
        self.assertEqual(len(first),125)
        self.assertEqual(len(first),len(set(first)))
    def test_exact_guard(self):
        q='Detailed passage about event number'
        s=self.s.for_query([q,'falcon'],np.eye(2))
        s._lexical=lambda *args:self.fail('literal bypass must avoid variant search')
        self.assertEqual(s.first(q,self.primary,[],self.v[:,0]),self.primary)
    def test_binding(self):
        with self.assertRaises(ValueError):self.s.for_query([self.q],np.eye(2))
        x=self.s.for_query([self.q,'falcon'],np.eye(2))
        with self.assertRaises(ValueError):x.first('other query',self.primary,[],self.v[:,0])
        self.assertFalse(hasattr(self.s,'_vectors'))
