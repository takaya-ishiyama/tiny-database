# tiny-database

Rust で永続化・B+Tree・クラッシュ復旧を学ぶ組み込み KV ストア。V1 の入口は
`transaction::Database` と `tinydb`。旧 `storage::Database` は追記ログ版の比較用で、
ファイル形式は別。**新しい空の専用ディレクトリ**を指定する。既存ログは自動変換しない。

## 試す

Rust stable（Linux で検証）。次を実行し、最初のプロセスを終了してから同じ DB を再度開く。

```sh
cargo run -p cli --bin tinydb -- open data.db <<'EOF'
begin
put recipe:1 肉じゃが
put recipe:2 だし巻き 卵
commit
.wal
flush
.pages
.btree
exit
EOF

cargo run -p cli --bin tinydb -- open data.db <<'EOF'
get recipe:1
begin
delete recipe:1
rollback
scan recipe:1 recipe:3
stats
exit
EOF
```

- 端末からの起動は対話式。キーは空白を含まない文字列、値は行の残り。引用符も文字として扱う。空キー・空値・任意のバイト列にはライブラリを使う。
- `scan START END` はバイト順の半開区間 [START, END)。上の例は 2 件。範囲が逆なら空。
- `begin` の外では 1 更新ごとに commit。`rollback` / EOF / `exit` は未確定の変更を捨てる。バッチ実行は最初のエラーで停止し、以前の commit は残る。
- `flush`（別名 `checkpoint`）は確定済みデータの再構築と物理回収。正常終了でも実施する。commit 自体はその前に WAL で永続化済み。
- `.pages` はページ数と I/O、`.btree` は直近 checkpoint の高さ・キー数とそれ以降の変更キー数、`.wal` は LSN とログ長。`stats` はこれらとキャッシュ統計を表示。観測・flush はトランザクション外で使う。

## ライブラリ

```rust
use transaction::{Database, Result};

fn example() -> Result<()> {
    let db = Database::open("data.db")?;
    let mut tx = db.begin()?;
    tx.put(b"counter".to_vec(), vec![1])?;
    assert_eq!(tx.get(b"counter")?, Some(vec![1]));
    tx.commit()?;
    assert_eq!(db.scan(b"c", b"d")?.len(), 1);
    db.flush()
}
```

複数スレッドでは同じ DB を共有する。読み取り専用は `db.read()?`、更新を伴う読み取りは必ず
`db.begin()?` から開始し、そのハンドル経由で読み書きする。ロック保持中に元の DB から再入しない。
同じ DB の二重 open は拒否。既定のロック待ち上限は 5 秒で、`begin_timeout` / `read_timeout` で変更できる。

[設計と復旧手順](docs/adr/0001-scope.md) ・ [形式の初期方針](docs/adr/0002-storage-format.md) ・
[テスト・計測結果](docs/testing.md) ・ [学習ロードマップ](docs/kv-store-roadmap.html)
