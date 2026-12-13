//! Small repeatable I/O experiment, not a throughput guarantee.
use std::{hint::black_box, time::Instant};
use transaction::{Database, Result};

fn key(n: u64) -> Vec<u8> {
    n.to_be_bytes().to_vec()
}
fn main() -> Result<()> {
    println!(
        "order,write_pct,legacy_us,tree_us,legacy_bytes,tree_bytes,depth,reads,writes,hit_pct"
    );
    for order in ["sequential", "random"] {
        for write in [10u64, 90] {
            let dir = tempfile::tempdir()?;
            let old = dir.path().join("append.log");
            let path = dir.path().join("tree");
            let mut legacy = storage::Database::open(&old)?;
            let db = Database::open(&path)?;
            let mut initial = db.begin()?;
            for n in 0..256 {
                legacy.put(key(n), vec![0; 64])?;
                initial.put(key(n), vec![0; 64])?;
            }
            initial.commit()?;
            db.flush()?;
            drop(db);
            let db = Database::open(&path)?;
            let mut seed = 423u64;
            let ops = (0..1000u64)
                .map(|n| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let id = if order == "random" {
                        seed >> 56
                    } else {
                        n % 256
                    };
                    (key(id), n * 31 % 100 < write)
                })
                .collect::<Vec<_>>();
            let start = Instant::now();
            for (k, put) in &ops {
                if *put {
                    legacy.put(k.clone(), vec![1; 64])?
                } else {
                    black_box(legacy.get(k));
                }
            }
            let old_time = start.elapsed().as_micros();
            let start = Instant::now();
            for (k, put) in &ops {
                if *put {
                    db.put(k.clone(), vec![1; 64])?
                } else {
                    black_box(db.get(k)?);
                }
            }
            db.flush()?;
            let new_time = start.elapsed().as_micros();
            let s = db.stats()?;
            let old_bytes = old.metadata()?.len();
            let new_bytes = path.join("pages").metadata()?.len() + s.wal_bytes;
            let m = s.cache;
            let hits = 100.0 * m.hits as f64 / (m.hits + m.misses) as f64;
            println!(
                "{order},{write},{old_time},{new_time},{old_bytes},{new_bytes},{},{},{},{hits:.1}",
                s.height, m.misses, m.flushes
            );
        }
    }
    Ok(())
}
