# C04 ゴミ箱移動の OS 別検証

2026-12-27 に、破棄可能な一時ディレクトリ、専用ダミー生成物、macOS では使い捨ての HFS+ ディスクイメージだけを使って確認しました。実ユーザーの既存ファイル、実プロジェクト、外部プロセスは対象にしていません。

## 実装方針

| OS | 採用する方法 | 採用しない方法 |
| --- | --- | --- |
| macOS | Foundation の `FileManager.trashItem(at:resultingItemURL:)`。返却された `resultingItemURL` を結果確認に使う | パスを自分で組み立てた `rename` への置き換え。FileProvider 領域やボリューム別ゴミ箱を OS が処理できなくなるため |
| Linux | freedesktop Trash Specification 1.0 のホームゴミ箱 `$XDG_DATA_HOME/Trash` の `files`・`info` を自分で扱い、移動は `renameat2(..., RENAME_NOREPLACE)`。初版では対象がホームゴミ箱と同じ device の場合だけ提供する | XDG Desktop Portal の `TrashFile`。fd ベースで同一性には有利だが、headless 環境では portal/D-Bus が存在しないことがあり、返り値は成功可否だけで移動先を取得できないため。未保守化した `trash` crate も採用しない |

`renameat2` または `RENAME_NOREPLACE` が使えない Linux 環境では、ゴミ箱移動を提供しません。どの OS でも、ゴミ箱移動に失敗した対象を直接削除へ切り替えません。

## 同一性の保証範囲

macOS・Linux とも、実行直前の `lstat` と移動 API の間の競合を完全に防ぐ compare-and-trash API はありません。したがって ghost の保証は次の範囲です。

* 移動前に、対象・親ディレクトリ・プロジェクト境界を再度確認する。
* 移動後に、移動先の device/inode を移動前の対象と比較する。
* 移動対象がシンボリックリンクへ置き換わっていた場合でも、リンク先のディレクトリではなくリンク自身が移動されることを OS 別の保証として利用する。リンク先実体は失われない。
* 一致しない場合は、その対象を「結果不明」または失敗として記録し、自動再試行・直接削除・移動先の推測的な巻き戻しをしない。
* 親ディレクトリやパス構成要素が競合中に別ディレクトリへ置き換わった場合は、誤った実体がゴミ箱へ移動済みになってから検出される可能性がある。これは API 上防止できないため、下記の提供条件を満たさない共有・書き込み可能な場所では機能自体を無効化する。

## 機能を提供する条件

次を確認できない対象には移動操作を表示せず、確認画面では HOLD とします。

### 共通

1. 対象、親ディレクトリ、プロジェクト境界が実行ユーザーの所有である。
2. 対象と親ディレクトリに group/other の書き込み権限がなく、他ユーザーが対象名を差し替えられない。
3. 対象へのパス構成要素にシンボリックリンクがない。
4. プロジェクト境界の内側にあり、選択時の device/inode・種別・プロジェクト境界と一致する。
5. 親ディレクトリに実行ユーザーの書き込み・検索権限がある。
6. 関連待受の再照合で LIVE ではない。
7. ファイルシステムがローカルである。`nfs`、`smbfs`、`cifs`、SSHFS/FileProvider 相当、または判定できないファイルシステムでは提供しない。
8. 実行直前の確認と移動後の device/inode が一致する。一致しない場合は成功扱いしない。

### macOS

1. `FileManager.trashItem` が対象ボリュームで成功する。
2. ゴミ箱がない、読み取り専用、権限不足などでエラーになった対象は、その対象だけ失敗として記録する。同一ボリュームで繰り返し発生する場合は以後の移動を無効化する。
3. API が返す移動先を記録し、別名へ変更された場合でもその返却値を結果確認に使う。

### Linux

1. 対象とゴミ箱が同じ device 上にある。異なる device へのコピーは行わない。
2. `$XDG_DATA_HOME/Trash` だけを使う。freedesktop 仕様には `$topdir/.Trash/$uid` / `$topdir/.Trash-$uid` もあるが、sticky bit・シンボリックリンク・マウント解決の検証を増やさないため、初版では別 device への対応としては採用しない。
3. `files`・`info` は実ディレクトリであり、シンボリックリンクではない。
4. 名前衝突では、`.trashinfo` の排他作成と `renameat2(..., RENAME_NOREPLACE)` で既存のゴミ箱項目を上書きしない。
5. `.trashinfo` に `Path` と `DeletionDate` を書く。`Path` はファイルシステムのバイト列を URL 形式でエスケープし、移動に失敗した場合は予約した `.trashinfo` を取り除く。

## 検証結果

| 条件 | macOS の結果 | Linux/freedesktop の結果 | 実装上の扱い |
| --- | --- | --- | --- |
| 通常移動 | `~/.Trash` へ移動し、返却 URL を取得できた | `files` へ device/inode を保ったまま移動できることを probe で確認 | 成功後に identity と返却/移動先を記録 |
| 名前衝突 | 2 件目が `node_modules 05-54-13-319` のように自動改名され、1 件目を上書きしなかった | `.1` などの未使用名を排他予約し、両方が残ることを probe で確認 | 返却名・実際の移動先を使い、事前に既知名を信用しない |
| 別マウント | 使い捨て HFS+ ボリュームでは `/Volumes/GhostC04/.Trashes/501/node_modules` へ移動し、ホームへのコピーではなかった | `/dev/shm` のように device が違う対象は移動前に拒否し、対象が残ることを probe で確認 | macOS はローカルボリュームのみ。Linux は device 不一致を常に拒否 |
| ゴミ箱非対応 | 読み取り専用 HFS+ ボリュームでは `NSCocoaErrorDomain code=3328` で失敗し、対象は残った | 不正な `$XDG_DATA_HOME` では移動前に失敗し、対象が残ることを probe で確認 | その環境/ボリュームでは操作を提供しない |
| 権限不足 | 親ディレクトリを `0500` にした対象は `NSCocoaErrorDomain code=513` で失敗した | 親ディレクトリを `0500` にした対象は `PermissionError` になり、対象が残ることを probe で確認 | 失敗を記録。直接削除や権限変更はしない |
| シンボリックリンク置換 | 対象パスをリンクへ置き換えた場合、リンク自身がゴミ箱へ移動し、リンク先実体は残った | POSIX `rename` でもリンク自身が移動し、リンク先実体が残ることを probe で確認 | ghost は事前にリンク対象を HOLD。競合で抜けた場合も identity 不一致として記録し、リンク先実体が移動されたとは扱わない |
| 実行中の置換 | compare-and-trash はないため、悪意ある同権限プロセスとの競合を完全には防止できない | 同左 | 所有者・権限・ローカルファイルシステムの条件を満たさない場所では機能を無効化。一致しない結果は成功扱いしない |

## 検証用スクリプト

* `scripts/probe_trash_macos.sh` — 実際の `FileManager.trashItem`、衝突、権限不足、シンボリックリンク、別マウント、読み取り専用ボリュームを確認する。ダミー項目は終了時に除去し、ディスクイメージは detach して削除する。
* `scripts/probe_trash_freedesktop.py` — Linux で使う freedesktop 形式の参照手順を一時ディレクトリ内で確認する。`REQUIRE_CROSS_MOUNT=1` を付けると `/dev/shm` による別 device 検証を必須にする。

CI では Linux probe と macOS probe を OS 別ジョブで実行します。

## 参照

* Apple FileManager `trashItem(at:resultingItemURL:)`: <https://developer.apple.com/documentation/foundation/filemanager/trashitem(at:resultingitemurl:)>
* freedesktop Trash Specification 1.0: <https://specifications.freedesktop.org/trash/1.0/>
* XDG Desktop Portal Trash: <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Trash.html>
