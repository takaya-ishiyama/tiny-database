## テストの書き方
- 単体テストは対象module内の `#[cfg(test)]` に置く
- 公開APIを使うプロパティテストは各crateの `tests/property.rs` に置く
- 再起動、ファイル切断、I/O障害を扱うテストは`storage/tests/crash_recovery.rs` に置く

## V1 検証

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --release --locked -- --include-ignored
cargo run --release -p transaction --example compare --locked
```

- `transaction/tests/property.rs`: BTreeMap との比較、1 フレームでの再起動と範囲検索、10 万件を実ディスクに書いて再読込、キー・値の境界、GC、破損、二重 open、共有読者、4 スレッドの read-modify-write。
- `transaction/src/crash.rs`: テスト専用の子プロセスをデストラクタなしで終了。203 バイトの WAL フレームを 0〜202 バイトまで書いた各点と、未 commit・WAL 同期後・ページ同期後・rename 後・ディレクトリ同期後・WAL 切り詰め後の 6 点。毎回、以前の確定値と更新の原子性を確認し、さらに追記・再 open。電源断の再現ではない。
- `cli/tests/property.rs`: tinydb バイナリを起動し、UTF-8、終了、再オープン、rollback、範囲、統計、バッチ失敗時の挙動を検証する。

### 比較結果（参考、Linux / Rust 1.100.1 / release）

256 キー、64 バイト値を事前投入し、同じ 1,000 操作を各版に適用。V1 は初期 checkpoint 後に開き直して開始し、最終 flush を時間に含めた。追記版は各更新で sync_data、旧値を残したまま。時間は 1 回の観測で、特に一時 FS の同期時間は実ディスクの指標にならない。

|順序|書込率|追記版 μs|V1 μs|追記版 bytes|V1 bytes|V1 ページ読/書|ヒット率|
|---|---:|---:|---:|---:|---:|---:|---:|
|連番|10%|505|22499|30260|36884|11 / 9|99.6%|
|連番|90%|464|2935|98260|36884|11 / 9|96.7%|
|乱数|10%|73|7411|30260|36884|11 / 9|99.6%|
|乱数|90%|1323|2327|98260|36884|11 / 9|96.8%|

追記版の読み取りはメモリの HashMap。V1 は cache hit でも木のページをデコードし、最後に木を再構築するため、この小さな試験では遅い。一方で繰り返し上書きしても checkpoint 後のサイズは一定。学習用上限 3 のままではこのデータで 815,124 bytes・高さ 6 だったが、キー長で上限を決めると 36,884 bytes・高さ 2 になった。ページ読は cache miss、書は dirty flush の回数（初期 open を含み、WAL・ファイルヘッダー・OS キャッシュ以下の I/O は含まない）。
