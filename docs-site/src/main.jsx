import React from 'react'
import ReactDOM from 'react-dom/client'
import { HashRouter, Navigate, Routes, Route, useLocation } from 'react-router'
import { useEffect } from 'react'
import './index.css'
import Layout from './components/Layout'
import DocsHome from './pages/DocsHome'
import DocPage from './pages/DocPage'

// Import all doc content, per version (10.1 current at /docs, 9.x at /v9/docs)
import { versions } from './content/versions'
import { redirects } from './content'

function ScrollToTop() {
  const { pathname, hash } = useLocation()
  useEffect(() => {
    const target = hash && document.getElementById(hash.slice(1))
    if (target) target.scrollIntoView()
    else window.scrollTo(0, 0)
  }, [pathname, hash])
  return null
}

ReactDOM.createRoot(document.getElementById('root')).render(
  <React.StrictMode>
    <HashRouter>
      <ScrollToTop />
      <Routes>
        <Route element={<Layout />}>
          {/* Current docs open on Start here. The archive keeps its directory. */}
          <Route path="/" element={<DocPage {...versions.current.pages['/docs/features']} />} />
          <Route path="/v9" element={<DocsHome version="v9" />} />
          {Object.entries(redirects).map(([from, to]) => (
            <Route key={from} path={from} element={<Navigate replace to={to} />} />
          ))}
          {Object.values(versions).flatMap(version => Object.entries(version.pages).map(([path, page]) => (
            <Route key={path} path={path} element={<DocPage {...page} version={version.id} />} />
          )))}
        </Route>
      </Routes>
    </HashRouter>
  </React.StrictMode>
)
