//! Line-oriented frontend. A session owns at most one write transaction.
use std::io::{self, BufRead, Write};
use transaction::{Database, Transaction};

fn render(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(text) => format!("{text:?}"),
        Err(_) => format!("{b:02x?}"),
    }
}

fn command<'db>(
    db: &'db Database,
    tx: &mut Option<Transaction<'db>>,
    line: &str,
) -> Result<String, String> {
    let mut args = line.split_whitespace();
    let cmd = args.next().unwrap_or("");
    let rest = args.collect::<Vec<_>>();
    let err = |e: transaction::Error| e.to_string();
    let mut output = String::from("OK");
    match (cmd,rest.as_slice()){
        ("put",[key,..]) if rest.len()>=2=>{
            let value=line.trim_start().strip_prefix("put").unwrap().trim_start().strip_prefix(key).unwrap().trim_start().as_bytes().to_vec();
            let key=key.as_bytes().to_vec();
            match tx {Some(t)=>t.put(key,value),None=>db.put(key,value)}.map_err(err)?;
        }
        ("get",[key])=>{
            let key=key.as_bytes();
            let value=match tx{Some(t)=>t.get(key),None=>db.get(key)}.map_err(err)?;
            output=value.map(|v|render(&v)).unwrap_or_else(||"NOT FOUND".into());
        }
        ("delete",[key])=>{
            let key=key.as_bytes();
            match tx{Some(t)=>t.delete(key),None=>db.delete(key)}.map_err(err)?;
        }
        ("scan",[start,end])=>{
            let (a,b)=(start.as_bytes(),end.as_bytes());
            let rows=match tx {Some(t)=>t.scan(a,b),None=>db.scan(a,b)}.map_err(err)?;
            output=rows.into_iter().map(|(k,v)|format!("{} {}",render(&k),render(&v))).collect::<Vec<_>>().join("\n");
        }
        ("begin",[]) if tx.is_none()=>*tx=Some(db.begin().map_err(err)?),
        ("commit",[])=>tx.take().ok_or("no active transaction")?.commit().map_err(err)?,
        ("rollback",[])=>tx.take().ok_or("no active transaction")?.rollback(),
        ("flush"|"checkpoint",[]) if tx.is_none()=>db.flush().map_err(err)?,
        ("stats"|".pages"|".btree"|".wal",[]) if tx.is_none()=>{
            let s=db.stats().map_err(err)?;
            let pages=format!("pages={} page_size=4096 reads={} writes={}",s.pages,s.cache.misses,s.cache.flushes);
            let tree=format!("depth={} checkpoint_keys={} pending_keys={}",s.height,s.checkpoint_keys,s.pending_keys);
            let wal=format!("lsn={} checkpoint_lsn={} wal_bytes={}",s.lsn,s.checkpoint_lsn,s.wal_bytes);
            output=match cmd{
                ".pages"=>pages,".btree"=>tree,".wal"=>wal,
                _=>format!("{pages} {tree} {wal} hits={} misses={} evictions={}",s.cache.hits,s.cache.misses,s.cache.evictions),
            };
        }
        ("help",[])=>output="put KEY VALUE | get KEY | delete KEY | scan START END | begin | commit | rollback | flush | stats | .pages | .btree | .wal | exit".into(),
        ("begin"|"flush"|"checkpoint"|"stats"|".pages"|".btree"|".wal",[])=>return Err("finish current transaction first".into()),
        _=>return Err("invalid command or arguments; type help".into()),
    }
    Ok(output)
}

pub fn run(
    db: &Database,
    mut input: impl BufRead,
    mut out: impl Write,
    interactive: bool,
) -> io::Result<()> {
    let mut tx = None;
    let mut line = String::new();
    let mut errors = false;
    loop {
        if interactive {
            write!(out, "tinydb> ")?;
            out.flush()?
        }
        line.clear();
        if input.read_line(&mut line)? == 0 || matches!(line.trim(), "exit" | "quit" | ".exit") {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        match command(db, &mut tx, line.trim_end_matches(['\n', '\r'])) {
            Ok(s) => writeln!(out, "{s}")?,
            Err(e) => {
                writeln!(out, "ERR {e}")?;
                errors = true;
                if !interactive {
                    break;
                }
            }
        }
    }
    drop(tx);
    db.flush().map_err(io::Error::other)?;
    if errors && !interactive {
        return Err(io::Error::other("batch aborted"));
    }
    Ok(())
}
