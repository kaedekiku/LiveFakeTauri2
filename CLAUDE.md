# LiveFake — CLAUDE.md

実況向け掲示板ブラウザ (Tauri v2 + Reactデスクトップアプリ)

## リポジトリ構成

```
├── apps/
│   ├── desktop/          # Tauri + Reactデスクトップアプリ (メインプロダクト)
│   │   ├── src/          # フロントエンド (App.tsx単一ファイル + styles.css)
│   │   └── src-tauri/    # Rustバックエンド (Tauriコマンド定義)
│   └── landing/          # 紹介ページ用ソース (未デプロイ、公開はGitHub Releasesのみ)
├── crates/
│   ├── core-fetch/       # HTTP取得・投稿フロー (core-parseに依存)
│   ├── core-parse/       # dat / subject.txt / bbsmenuパーサ (依存なし)
│   └── core-store/       # JSON永続化 / SQLiteキャッシュ
├── docs/                 # USER_MANUAL / CSS_CUSTOMIZE
└── scripts/              # ビルド・リリース・プローブ用スクリプト
```

### crate 依存関係

```
Tauri App (livefake)
├── core-fetch  (HTTP取得: reqwest, encoding_rs) → core-parse
├── core-store  (永続化: rusqlite, dirs)
├── core-parse  (パーサ: 外部依存なし)
└── core-twitch (Twitch チャット受信: tokio-tungstenite + rustls。aws-lc-rs を引き込まないこと)
```

## 開発コマンド

```bash
# --- セットアップ ---
cd apps/desktop && npm install

# --- 開発サーバー ---
cd apps/desktop && npx tauri dev          # Tauri + Vite (フル)
cd apps/desktop && npx vite --port 1420   # フロントエンドのみ

# --- ビルド ---
cd apps/desktop && npx tauri build            # 本番ビルド (Tauri)
cd apps/desktop && npx tsc && npx vite build  # フロントエンドのみ
cargo check --workspace                       # Rust型チェック

# --- 開発の確認用のビルド (ふだん使っている LiveFake を閉じずに、横で起動できる) ---
cd apps/desktop && npx tauri build --no-bundle --config src-tauri/tauri.test.conf.json
# 識別子が io.livefake.browser.test になり (二重起動の防止が別扱い)、ウィンドウの題名に「(テスト用)」が付く。
# この exe は配布物やふだん使う LiveFake に入れないこと

# --- テスト ---
cargo test --workspace                    # Rustユニットテスト
cargo test --workspace -- --ignored       # ネットワーク接続テスト含む
cd apps/desktop && npm run test:e2e       # E2E (確認用の識別子で Tauri を起動し実際の5chサーバーと通信。ふだんの LiveFake と並べて動く。
                                          # 保存先は毎回つくる空のフォルダ target/e2e-data/run-… で、ふだんのデータには書かない。
                                          # 窓は画面に出ない (src-tauri/tauri.e2e.conf.json の visible: false)。
                                          # 窓を出して見るときは npm run test:e2e -- -Foreground)

# --- Lint ---
cargo clippy --workspace -- -D warnings  # Rust lint
cd apps/desktop && npx tsc --noEmit      # TypeScript型チェック
```

## スキル (スラッシュコマンド)

| コマンド | 用途 |
|---------|------|
| `/build` | フルビルド (Rust + フロントエンド + Tauri) |
| `/dev` | 開発サーバー起動 |
| `/test` | テスト実行 (`rust\|e2e\|landing\|all`) |
| `/lint` | Lint一括実行 (`rust\|ts\|all`) |
| `/ci` | CI再現 (チェック一括実行) |
| `/deps` | 依存関係の更新・監査 |
| `/probe` | 5ch.io 接続プローブ |
| `/release` | リリース準備 (バージョン更新・検証) |
| `/stats` | プロジェクト統計表示 |
| `/landing` | ランディングページ操作 |

## コマンド (対話型ガイド)

| コマンド | 用途 |
|---------|------|
| `/add-command` | 新規Tauriコマンド追加ガイド |
| `/debug-5ch` | 5ch.io接続問題デバッグ |
| `/explain-crate` | Rustクレート構造解説 |
| `/find-handler` | Tauriコマンド/機能の実装箇所特定 |
| `/migration-check` | 破壊的変更の影響範囲チェック |
| `/review-diff` | git diffレビュー |
| `/summarize` | 最近の変更要約 |

## アーキテクチャ要点

- **フロントエンド**: `App.tsx` 単一ファイルモノリス。状態は `useState`/`useEffect` で完結。外部UIライブラリ不使用
- **スタイル**: `styles.css` 単一ファイル。`.dark` クラスでダークモード切替
- **ランタイム依存**: react, react-dom, @tauri-apps/api, lucide-react のみ
- **Tauri IPC**: `invoke()` は `isTauriRuntime()` チェックで囲む。コマンド名は snake_case、パラメータはcamelCase
- **Rust crate**: 各crateは単一 `lib.rs` を維持 (2000行超まで分割しない)
- **エラー処理**: Tauriコマンドは `Result<T, String>`、ライブラリcrateは `thiserror` カスタム型
- **5ch固有**: レスポンスは Shift_JIS デコード必須、URLは `normalize_5ch_url()` を通す
- **永続化**: localStorage (`desktop.*` プレフィックス) + JSON/SQLite (core-store 経由)

## コード規約

詳細は `.claude/rules/` を参照:  

- **Rust**: `.claude/rules/rust.md` — エラー処理、シリアライズ、5ch固有ルール、テスト
- **React/TypeScript**: `.claude/rules/react.md` — IPC、永続化、スタイリング、セキュリティ

### 重要な禁止事項
- `unwrap()` 禁止 (ネットワーク応答・ファイルI/O)
- `.catch(() => {})` 禁止 — エラーは `console.warn` でログ
- 新規npm依存の無断追加禁止
- Cookie値のログ記録禁止 (MonaTicket等のセッションCookie含む)
- `App.tsx` の分割禁止 (明示的指示がない限り)
- リリースビルドで `cargo build --release -p livefake` を直接使用禁止 — 必ず `npx tauri build` を通すこと (フロントエンドが埋め込まれず白画面になる)

## ドキュメント

| ファイル | 内容 |
|---------|------|
| `README.md` | プロジェクト概要 (GitHubトップページ) |
| `SPEC.md` | 技術仕様書 |
| `REQUIREMENTS.md` | 機能要件定義書 |
| `docs/USER_MANUAL.md` | ユーザー向け説明書 |
| `docs/CSS_CUSTOMIZE.md` | CSSカスタマイズガイド (custom.css) |

## リリース

- `/release` スキル — バージョン更新・検証・差分確認（コミットやビルドは行わない）
- タグ push (`git push origin v<バージョン>`) で GitHub Actions が Windows ビルド・Release 作成を自動実行
- `scripts/prepare_release_metadata.py` で `latest.json` を生成・検証

---

## LiveFakeTauri2 固有ルール

本プロジェクトは LiveFake (5ch-browser-template ベース) の、実況向け機能を追加したフォーク版である。

### 必読ドキュメント

- `REQUIREMENTS.md` — 全機能の要件定義書。実装前に必ず該当セクションを確認すること。

### 追加対応サイト

| サイト | エンコーディング | 備考 |
|--------|----------------|------|
| したらば (`jbbs.shitaraba.net`) | EUC-JP | HTML形式(DT/DDタグ) |
| JPNKN (`bbs.jpnkn.com`) | Shift_JIS | dat形式 |

### ライセンス制約

- **GPL ライセンスのライブラリは使用禁止**（GPLv2 / GPLv3 / AGPL いずれも不可）
- Rust crate 追加時は `cargo deny check licenses` で確認
- npm パッケージ追加時は `npx license-checker --excludePrivatePackages --failOn "GPL-2.0;GPL-3.0;AGPL-3.0"` で確認
  (`--excludePrivatePackages` は `"private": true` の livefake 自身を除外するために必要)
- 依存 (Rust crate / npm パッケージ) を追加・更新したら `python scripts/generate_third_party_licenses.py` で
  `apps/desktop/public/THIRD_PARTY_LICENSES.txt` を生成し直してコミットする (配布 ZIP・アプリ内表示に使用。
  release ワークフローが `--check` で検証し、古いままだとリリースが失敗する)

### 設定ファイル方針

- Portable 形式: 全設定ファイルは EXE 同梱フォルダの `data/` に保存 (作業フォルダ基準にしない)
- **AppData (`%APPDATA%` / `%LOCALAPPDATA%` / `%TEMP%`) にファイルを作らない**。WebView2 のデータは `data/webview/`、
  一時ファイルは `data/tmp/`。新しいウィンドウを作るときは必ず `portable_webview()` を通す (通さないと AppData に作られる)。
  `std::env::temp_dir()` は起動時に `data/tmp/` を指すようにしてある
- **レジストリに書き込まない** (読み取りはフォント一覧・SAPI 音声一覧のみ)。`winreg` で書き込み系 API を使わないこと
- 既存の localStorage 依存は段階的にファイルベース（INI/JSON）に移行
- INI ファイル（`settings.ini`）: App / Speech / Proxy / Posting / Window セクション
- JSON ファイル: ng-settings / id-highlights / text-highlights / cookies / board-catalog / thread-history

### 新規 crate 追加時の規約

- `crates/` 配下に作成し、Cargo.toml の workspace members に追加
- 既存 crate の依存関係パターンに従う（core-parse は外部依存なし等）
- エラー処理: ライブラリ crate は `thiserror` カスタム型

### Windows 固有機能

- SAPI（COM）: STA スレッドで実行すること
- 棒読みちゃん: コマンドインジェクション対策必須（ヌルバイト除去・2000文字制限）

### 過去の不具合から得た教訓

#### UIバグの再調査時の原則
- 「直したはずなのに再発した」という報告を受けた場合、同種のCSS修正を重ねる前に、対象要素がDOM上でどの親コンテナに属しているか(固定高さ・overflow未設定など)を必ず確認する。
- ユーザー自身が再現条件から仮説を示している場合は、まずその仮説をコードで裏付けられないか検証する。

#### 幅・比率の実装前確認
- 「AとBの幅の比率」のような相対指定を実装する前に、どちらを広くするのか一度言葉で確認してから flex 値を割り当てる。

#### COM/ブロッキングAPIを呼ぶTauriコマンド
- SAPI・棒読みちゃん・VOICEVOXなど、OS APIやブロッキング処理を呼ぶTauriコマンドには必ず `#[tauri::command(async)]` を付与する。非asyncコマンドはメインスレッドをブロックし、UI全体がフリーズする。

#### クイックフォローアップリリースのノート作成
- 直前のリリースが大型アップデート直後の不具合修正である場合、READMEの「最新の更新」には今回分に加えて前回リリースの内容も累積して記載する。

#### SIKI互換クラスのリファクタ時チェック
- 複数のクラスを1つの要素にまとめるリファクタを行う際は、docs/CSS_CUSTOMIZE.mdのSIKI互換対応表と照合し、既存のエイリアスクラス(例: .postform-foot)を落としていないか確認する。`.claude/hooks/check-siki-classes.js`(PostToolUse フック)が App.tsx 編集時に機械的にも警告する。

### 実装優先順

Phase 1: 基盤調整（自動更新間隔可変、自動スクロール、Portable設定）
Phase 2: マルチサイト対応（したらば、JPNKN の閲覧・書き込み）
Phase 3: 実況機能（新着ペイン、字幕ポップアップ、音声読み上げ）
Phase 4: ハイライト・コンテキストメニュー（15色、トグル）
Phase 5: インフラ（プロキシ、ImageViewURLReplace、Cookie管理）
