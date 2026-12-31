# WEB06 — Legacy Explorer File Inventory

This document records the audit, migration, and cleanup of legacy static explorer artifacts under `apps/explorer/` for U-PoW v1.0.7 (`UPOW-TESTNET-2`).

## Reference Audit

Before removing any file, repository-wide references were checked for `home.html`, `index.html`, `legal.html`, `app.js`, `orbit.js`, and `style.css`:

- `apps/explorer/server.py`: previously listed legacy fallbacks in `READ_FILES` (removed once SPA + 503 missing-dist fallback replaced them).
- `scripts/web-miner.py`: previously mapped `/style.css` to `apps/explorer/style.css` (migrated to standalone `apps/web-miner/miner.css`).
- `apps/web-miner/index.html`: previously linked `/style.css` (migrated to `/mine/miner.css`).
- `apps/explorer/home.html`: self-referenced `/orbit.js` (removed together).
- `README.md` / audit docs: historical prose mentions only (preserved unmodified).

## Keep / Migrate / Remove Inventory

| Path | Decision | Rationale |
| --- | --- | --- |
| `apps/explorer/server.py` | **Keep (Updated)** | Active read-only explorer HTTP/SSE/WS server, CSP hardening, nested `/explorer/*` SPA routes, safe storage allowlist, `keys.wasm` route on `/mine/<rel>`. |
| `apps/explorer/seo.py` | **Keep (Updated)** | Dynamic workspace version from `Cargo.toml`, duplicate-tag stripping, route-specific `<h1>` and SSR fallback, `UPOW_PUBLIC_ORIGIN`, file-mtime sitemap `lastmod`. |
| `apps/explorer/ui/**` | **Keep (Updated)** | Active React/Vite SPA source (`Home`, `Explorer`, `Mine`, `Guide`, `Whitepaper`, `Legal`). |
| `apps/explorer/static/**` | **Keep** | Favicons, touch icons, OG image, PWA manifest served at root. |
| `apps/explorer/requirements.txt` | **Keep** | Python server runtime dependency declaration. |
| `apps/web-miner/miner.css` | **Migrate (New)** | Standalone dark-theme stylesheet extracted for the fallback Web Miner page so `apps/web-miner` has zero dependency on `apps/explorer/style.css`. |
| `apps/web-miner/index.html` | **Migrate (Updated)** | Updated stylesheet link from `/style.css` to `/mine/miner.css`. |
| `scripts/web-miner.py` | **Migrate (Updated)** | Serves `/miner.css` from `apps/web-miner/miner.css`. |
| `apps/explorer/home.html` | **Remove** | Obsolete v1.0.2 static landing page superseded by React SPA `HomePage.tsx` and SSR shell in `seo.py`. |
| `apps/explorer/index.html` | **Remove** | Obsolete v1.0.2 static explorer page superseded by React SPA `ExplorerPage.tsx`. |
| `apps/explorer/legal.html` | **Remove** | Obsolete static legal page superseded by React SPA `LegalPage.tsx`. |
| `apps/explorer/app.js` | **Remove** | Obsolete vanilla JS explorer client superseded by `apps/explorer/ui/src/**`. |
| `apps/explorer/orbit.js` | **Remove** | Obsolete landing page script referenced only by deleted `home.html`. |
| `apps/explorer/style.css` | **Remove** | Obsolete shared stylesheet; Web Miner migrated to `apps/web-miner/miner.css` and SPA uses `packages/ui/src/theme.css` + `apps/explorer/ui/src/styles.css`. |

## Missing `dist/` Behavior

When `apps/explorer/dist/index.html` is absent, `apps/explorer/server.py` no longer falls back to stale v1.0.2 HTML files. Instead:

- `/guide` still renders `render_guide_html()` directly from `GUIDE.md` without inline scripts.
- All other HTML routes return an honest HTTP `503` plain-English HTML page explaining that the SPA build is missing (`npm --prefix apps/explorer/ui run build`).

## Rollback Path

All removed files remain intact in git history prior to this change and can be restored with:

```powershell
git checkout HEAD -- apps/explorer/home.html apps/explorer/index.html apps/explorer/legal.html apps/explorer/app.js apps/explorer/orbit.js apps/explorer/style.css
```
