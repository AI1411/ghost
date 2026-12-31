# ghost 👻

開発用ファイルの容量と、起動したままのサーバーを PC 全体から調べる TUI。macOS と Linux に対応し、確認した生成物だけをゴミ箱へ移せます。

![ghost の概要画面。ディスク使用量、開発ツール別の容量、待受状況を表示](docs/screens/overview.svg)

たとえば、184 日間変更されていない 7.2 GiB の `node_modules`。同じ場所で開発サーバーが動いていれば、容量の横から待受ポートや PID を確認できます。画面例の値は架空のデータです。

## v0.1 でできること

- ホーム配下または指定した探索範囲にある `node_modules`、`.venv`、`.next`、`target`、既知の npm/Cargo/pip/Homebrew/pnpm/Yarn/uv/Gradle キャッシュを計測する
- 自分の TCP LISTEN を IPv4 / IPv6 で列挙し、プロセス・PID・作業場所・稼働時間を表示する
- 同じプロジェクト境界にある生成物と待受を関連付け、OLD・LARGE・LIVE・DETACHED・PARTIAL を表示する
- 種類や状態で絞り込み、検索、並べ替え、詳細表示、関連待受への移動、再スキャンを行う
- 依存関係やビルド生成物を個別に選び、直前照合と確認のうえでゴミ箱へ移動する

診断は読み取り専用です。v0.2 の整理機能では、選択して確認した生成物だけを直前の再照合付きで OS のゴミ箱へ移動します。対応環境では自分の待受プロセスだけを個別確認のうえ通常終了を一度だけ要求できます。直接削除、強制終了、外部送信、履歴保存、常駐は行いません。安全条件を満たさない環境ではこれらの操作を提示しません。

## ビルドと起動

Rust の toolchain は `rust-toolchain.toml` に固定しています。

```sh
cargo build --release --locked
./target/release/ghost
```

`ghost` と `ghost scan` は同じ診断 TUI を開き、現在のユーザーのホーム配下と既知の個人用キャッシュを調べます。探索範囲を絞る場合はパスを指定します。

```sh
./target/release/ghost scan ~/dev ~/work
```

`ghost port 3000` で自分の TCP 待受をポート番号（1〜65535）の完全一致で絞り込んだ Ports 画面を開きます。ディスク計測は並行して進みます。定期更新でも条件を保持し、一覧で `Esc` を押すと全ポートに戻ります。

端末（TTY）がない環境では TUI を起動せず、ヘルプを表示します。管理者権限は不要です。

## 操作

| キー | 操作 |
| --- | --- |
| `1` / `2` / `3` / `Tab` | Overview / Storage / Ports を開く |
| `↑` / `↓` / `PageUp` / `PageDown` | 選択や詳細を移動 |
| `Home` / `End` | 一覧・検索結果や詳細・ヘルプ・診断の先頭／末尾へ移動（対応端末では `Fn+←` / `Fn+→`） |
| `Enter` | 詳細を開く、検索やフィルタを確定 |
| `/` | パス・種別・プロセス名・PID・ポートを検索 |
| `b` / `B` | Storage で計測完了後に全生成物の比較基準を設定・更新 / 解除。基準は終了時に破棄 |
| `d` | 基準設定後に差分表示を切り替える。`r` で再計測すると増加量順に表示。Enter でフルパスと容量を確認。NEW は新規、GONE は消失、? は比較不能 |
| `g` | Storage でプロジェクト別の合計容量・整理候補容量・待受ポートを表示。Enter で内訳、Esc で元の行、g で通常一覧へ戻る |
| `f` | Storage の種類・状態フィルタを編集 |
| `Shift+R` | Storage / Ports 一覧の検索・絞り込みを解除（並び順と整理対象は維持） |
| `s` | Storage / Ports の並べ替えを切り替える |
| `p` | Storage または Overview から関連する待受へ移動 |
| `Space` | 整理対象の選択を切り替える |
| `v` | Storage で絞り込み外も含めて選択済みだけを表示。`Space` で解除、`Esc` で元の一覧へ |
| `c` | 選択した整理対象の確認画面を開く |
| `x` | 選択した待受プロセスの終了確認を開く |
| `r` | ディスクと待受を再スキャン |
| `i` / `?` | 診断範囲と失敗理由 / 操作ヘルプ |
| `Esc` | 詳細・検索・関連待受表示から戻る |
| `q` / `Ctrl-C` | 終了 |

80 列 × 24 行では補助列を減らし、さらに狭い端末では簡略表示へ切り替わります。色がなくても文字と記号で状態を判別できます。

## 探索範囲と制限

- 既定では隠しディレクトリ、`~/Library`、ゴミ箱、別マウント、シンボリックリンク先を一般探索から外します。明示した起点自体が隠しディレクトリでも探索できますが、`.git` とゴミ箱は対象外です。
- macOS の `/tmp` はシンボリックリンクなので、明示する場合は `/private/tmp` のような解決済みパスを使ってください。
- 容量は割り当て済みブロックの概算です。ハードリンクは端末内のデバイス番号と inode で重複を除きます。親子で対象が重なった場合は外側だけを計上します。
- 待受は自分のプロセスだけを対象にし、5 秒ごとに更新します。作業場所やプロセス情報を取得できない場合は、不明とゼロを区別して表示します。
- ファイル内容、プロセスの引数、環境変数は収集しません。パスやプロセス名の制御文字は表示用にエスケープします。

## OS ごとの前提

キャッシュは読み取り専用で、Storage 詳細から種類を確認できます。追加の計測対象は pnpm（macOS `~/Library/pnpm/store`、Linux `~/.local/share/pnpm/store`）、Yarn Classic（macOS `~/Library/Caches/Yarn`、Linux `~/.cache/yarn`）、uv（`~/.cache/uv`）、Gradle（`~/.gradle/caches`）です。個別設定による移動先は追跡しません。

| OS | 使用する情報源 |
| --- | --- |
| macOS | `lsof`、`ps`、`mount`、ファイルシステムメタデータ |
| Linux | `/proc/net/tcp*`、`/proc/<pid>`、`mount`、ファイルシステムメタデータ |

これらは読み取り専用で利用します。パッケージ管理ツールはキャッシュ検出のために実行しません。

## 開発と検証

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked
cargo test --locked
python3 scripts/verify_readonly_pty.py
cargo build --release --locked
python3 scripts/benchmark_large_scan.py
```

CI は macOS / Linux で上記の lint、テスト、読み取り専用監査、10 万ファイル走査中の応答性計測を実行します。受け入れ条件 A1–A7 と性能目標の記録は [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) にまとめています。

## 設計資料

- [要件定義](REQUIREMENTS.md) — 探索範囲、容量の数え方、稼働判定、受け入れ条件
- [画面設計](DESIGN.md) — 概要・容量内訳・待受一覧の画面と操作、将来の整理確認案
- [詳細設計](docs/DETAILS.md) — データ構造、OS 別の計測、画面の状態管理、検証方法
- [受け入れ記録](docs/ACCEPTANCE.md) — A1–A7、性能目標、OS 別の確認方法
- [実装タスク一覧と進捗](https://github.com/AI1411/ghost/issues/55) — 先行タスク、着手順、受け入れ条件ごとの検証先
