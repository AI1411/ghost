# C06 サーバー停止の本人性確認と OS 別判定

2026-12-27 に、テストで起動した専用子プロセスだけを使って確認しました。実ユーザーの既存プロセス、外部プロセス、システムプロセスは対象にしていません。この文書は停止機能の設計と提供条件を記録するもので、C06 時点ではアプリへ停止操作を実装していません。

## OS 別の採用方法

| OS | 採用する方法 | 提供条件 | 採用しない方法 |
| --- | --- | --- | --- |
| Linux | `pidfd_open(pid, 0)` でプロセスを固定し、`pidfd_send_signal(pidfd, SIGTERM, NULL, 0)` を一度だけ送る | `pidfd_open` / `pidfd_send_signal` が実行環境で使え、`/proc` から所有者・開始 tick・cwd・socket inode・exec 時 auxiliary vector を再確認できる | 数値 PID だけへの `kill`、PID 再利用後の推測、SIGKILL、自動再試行 |
| macOS | `PROC_PIDUNIQIDENTIFIERINFO` で `p_uniqueid` / `p_idversion` を読み、pid と `p_idversion` を持つ audit token を `proc_signal_with_audittoken(token, SIGTERM)` へ一度だけ渡す | 専用子プロセスによる実行時 probe で、誤った `p_idversion` が `ESRCH`、一致 token だけが SIGTERM を送れることを確認できる | 数値 PID だけへの `kill`、`proc_terminate_with_audittoken`（memory status により SIGKILL になり得る）、SIGKILL、自動再試行 |

Linux の pidfd は、open 後に数値 PID が再利用されても参照先プロセスを固定します。macOS の audit token による signal は、XNU が pid と `p_idversion` を照合し、対象プロセスの参照を保持したまま signal するため、確認後に数値 PID だけが再利用されたプロセスへは送られません。`p_uniqueid` は世代をまたいだ同一性の確認に使い、`p_idversion` は exec による変化も検出します。

macOS で使う `PROC_PIDUNIQIDENTIFIERINFO` と audit token の語構成は公開 SDK の安定した高水準 API ではなく、XNU の ABI に依存します。そのため ghost はバージョン番号だけで提供可否を決めず、停止操作を初めて使う前に専用子プロセスで一度だけ実行時 probe を行います。probe に失敗した環境では停止操作を提示しません。

## 対象として保持する識別情報

停止候補を選択した時点では、次をセットで保持します。どれか一つでも欠けている対象には停止操作を出しません。

1. endpoint key（address family、address、scope id、port、PID、開始識別値）。
2. 所有者 UID。実行ユーザーの実効 UID と一致すること。
3. プロセス開始識別値。Linux では `/proc/<pid>/stat` の start ticks と `/proc/<pid>/auxv` の exec 時情報、macOS では `p_uniqueid` / `p_idversion` と `proc_bsdinfo` の開始時刻。
4. 作業ディレクトリと、選択時に関連付けたプロジェクト境界。
5. Linux では選択した待受 socket の inode。macOS では lsof が報告する endpoint と PID の組。
6. 選択時刻と、選択した Ports 観測の世代。

プロセス名は表示と補助情報に使いますが、本人性の根拠にはしません。`exec`・cwd 変更・socket の再バインドは、ユーザーが確認した対象の状態変化として保守的に保留します。

## 実行直前の再照合

独立した確認画面で、キャンセルを初期選択にし、次の順で一度だけ判定します。

1. Ports を新しく取得する。取得が失敗・部分取得・timeout の場合は停止しない。
2. 選択した endpoint key が現在も存在し、同じ PID・開始識別値に属することを確認する。
3. 所有者 UID が実行ユーザーの実効 UID と選択時の値の両方に一致することを確認する。
4. cwd とプロジェクト境界が選択時と一致することを確認する。
5. Linux: socket inode が一致し、`pidfd_open` 後に start ticks・cwd・socket inode・auxiliary vector をもう一度読み直して一致することを確認する。一致しなければ fd を閉じて停止しない。auxiliary vector が読めない環境では停止を提供しない。
6. macOS: `p_uniqueid` / `p_idversion`・所有者・開始時刻・cwd・endpoint を読み直して一致することを確認する。`p_idversion` が変わった場合は、同一の生涯を持つプロセスであっても exec 後の別状態として停止しない。
7. 対応 OS の固定手段で SIGTERM を一度だけ送る。固定手段を開けない、照合できない、signal が `ESRCH` / `EPERM` / unsupported を返した場合は追加操作をしない。

この再照合は「選択時と同じサーバーである」ことを確認するものであり、同じポートを再利用しているだけの別プロセスを停止対象にしません。Storage の整理操作からは呼び出しません。

## 実行後の扱い

1. SIGTERM を送れても、プロセスが終了しなければ追加停止しない。SIGKILL は送らない。
2. 終了後に同じポートが再利用された場合は、現在の PID と状態を新しいプロセスとして表示する。旧識別情報で追いかけない。
3. 停止しない・停止できない・結果不明は区別して記録する。自動再試行はしない。
4. probe 未実施、probe 失敗、識別情報欠落、部分取得、ユーザーがキャンセルした場合は実行しない。

## 検証

* `scripts/probe_process_stop_linux.py` — 使い捨ての TCP listener 子プロセスで、SIGTERM、終了済み pidfd の `ESRCH`、同一ポート再起動時の識別不一致、識別情報欠落の拒否を確認する。GitHub Actions `ubuntu-latest` で実行する。
* `scripts/probe_process_stop_macos.py` — 使い捨ての `sleep` 子プロセスで、誤った `p_idversion` の拒否、一致 audit token による一度の SIGTERM、消失後の `ESRCH`、再起動後の識別差、存在しない PID の拒否を確認する。cloud macOS arm64 と GitHub Actions `macos-latest` で実行する。

2026-12-27 の cloud macOS arm64 では macOS probe の全項目が合格しました。Linux probe は CI の Ubuntu ジョブで継続確認します。

## 参照

* Linux `pidfd_open`: <https://man7.org/linux/man-pages/man2/pidfd_open.2.html>
* Linux `pidfd_send_signal`: <https://man7.org/linux/man-pages/man2/pidfd_send_signal.2.html>
* Linux `/proc/<pid>/auxv`: <https://man7.org/linux/man-pages/man5/proc_pid_auxv.5.html>
* XNU `proc_info.c` の audit token signal と identity 照合: <https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/proc_info.c>
* XNU `proc_info_private.h` の `proc_uniqidentifierinfo`: <https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/proc_info_private.h>
