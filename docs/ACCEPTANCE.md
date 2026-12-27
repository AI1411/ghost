# v0.1 受け入れ記録

v0.1 は読み取り専用の診断版です。生成物の移動、削除、プロセス停止は v0.2 候補であり、この版では提供しません。

## 確認環境

| 環境 | 前提 |
| --- | --- |
| macOS | `lsof`、`ps`、`mount` を利用。cloud macOS arm64 で実機確認 |
| Linux | `/proc` の TCP 表・プロセス情報と `mount` を利用。GitHub Actions `ubuntu-latest` で確認 |
| 共通 | Rust 1.88.0、POSIX 疑似端末、管理者権限なし |

CI では macOS / Linux の両ジョブで `cargo fmt`、`cargo clippy`、`cargo build`、`cargo test`、読み取り専用監査、10 万ファイル計測を実行します。macOS ジョブが GitHub Actions 側で skip になった場合は、cloud macOS arm64 で同じコマンドを実行した記録を使います。

## A1–A7 と性能目標

| 条件 | macOS の記録 | Linux の記録 | 検証先 |
| --- | --- | --- | --- |
| A1 複数の開発場所と共通キャッシュ | 合格 | 合格 | `tests/storage_regression.rs`、`cargo test --locked` |
| A2 重複起点・入れ子・リンク・ハードリンク | 合格 | 合格 | `tests/storage_regression.rs`、`tests/compatibility.rs` |
| A3 60 日・1 GiB・LIVE の同時判定 | 合格 | 合格 | `tests/judgment_integration.rs` |
| A4 同名別プロジェクトと IPv4/IPv6 | 合格（実 localhost 待受で確認） | 合格（同じ結合テストを CI で実行） | `tests/judgment_integration.rs` |
| A5 取得失敗・一部欠落・正常な 0 件 | 合格 | 合格 | `tests/runtime_regression.rs` |
| A6 再走査中の世代競合と PID 再利用 | 合格 | 合格 | `tests/runtime_regression.rs` |
| A7 80×24・単色・中断・読み取り専用 | 合格。`q` と Ctrl-C の両方で `stty -g` が復元され、fixture 差分・識別文字列露出・ネットワークソケットはゼロ | 合格。同じ監査を CI で実行 | `scripts/verify_readonly_pty.py` |
| 性能目標 | 合格。100,000 ファイル、3 試行、ウォームキャッシュで初回描画 p95 20.00ms、操作反映 p95 2.14ms、終了 p95 5.61ms | 合格。Ubuntu 26.04.1 x86_64、3 試行、ウォームキャッシュで初回描画 p95 1.97ms、操作反映 p95 0.71ms、終了 p95 5.41ms | `scripts/benchmark_large_scan.py`、CI の `target/q05-large-scan-report.json` |

未達や未計測が出た場合は、該当する CI ジョブを失敗させて確認できます。継続的な性能劣化や OS 固有の不合格が見つかった場合は、個別 issue で追跡します。

## クリーン環境での確認

2026-12-27 に `/private/tmp/ghost-q06-clean` へ target なしでコピーした cloud macOS arm64 環境で、README の検証コマンドを上から順に実行しました。`cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo build --locked`、`cargo test --locked`、`python3 scripts/verify_readonly_pty.py`、`cargo build --release --locked`、`python3 scripts/benchmark_large_scan.py` はすべて合格しました。

同じクリーン環境の最適化ビルドを 80×24 の疑似端末で起動し、Overview の初回画面、`?` のヘルプ、Storage の fixture 表示、`r` の再走査、`q` の終了を確認しました。fixture は `/private/tmp` 配下の canonical path を使いました。

## 受け入れ手順

クリーンな環境では次の順で確認します。

```sh
cargo build --locked
cargo test --locked
python3 scripts/verify_readonly_pty.py
cargo build --release --locked
python3 scripts/benchmark_large_scan.py
```

`verify_readonly_pty.py` は 80×24 の疑似端末で、通常終了と Ctrl-C 中断、Storage 検索、詳細、Ports、診断表示、fixture の不変、識別文字列の非露出、ネットワークソケット非保有を確認します。

`benchmark_large_scan.py` は 1,000 検出対象・通常ファイル計 100,000 件を作り、最適化ビルドの初回描画、走査中の移動/絞り込み反映、終了時間を JSON で記録します。
