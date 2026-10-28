#![allow(missing_docs, clippy::print_stdout, reason = "throwaway benchmark")]

use std::time::Instant;

use stencil_db::sqlite::conn::{Conn, OpenOptions, Target};

fn main() {
	let path = std::env::args().nth(1).expect("path");
	let t = Instant::now();
	let mut conn = Conn::new();
	conn.open(Target::file(&path), &OpenOptions::default()).unwrap();
	println!("{:>9.1} ms  open (read-only {})", t.elapsed().as_secs_f64() * 1e3, conn.read_only());
	let queries = [
		r#"SELECT "_rowid_",* FROM big LIMIT 50000 OFFSET 0"#,
		r#"SELECT "_rowid_",* FROM big LIMIT 100 OFFSET 4900000"#,
		"SELECT count(*) FROM big",
		"SELECT count(*) FROM big WHERE id BETWEEN 2500000 AND 2501000",
		"SELECT count(*) FROM big WHERE cat = 'beta'",
		"SELECT cat, count(*), avg(val) FROM big GROUP BY cat",
		r#"SELECT "_rowid_",* FROM big ORDER BY val LIMIT 50000 OFFSET 0"#,
		r#"SELECT "_rowid_",* FROM big ORDER BY val LIMIT 50000 OFFSET 50000"#,
		r#"SELECT "_rowid_",* FROM big ORDER BY name DESC, id LIMIT 100"#,
	];
	for sql in queries {
		let t = Instant::now();
		let rows = conn.fetch_all(sql, None).unwrap();
		let first = format!("{:?}", rows.rows.first().map(|r| &r[..r.len().min(4)]));
		println!(
			"{:>9.1} ms  {:>6} rows  {sql}\n             {}",
			t.elapsed().as_secs_f64() * 1e3,
			rows.rows.len(),
			first.chars().take(100).collect::<String>()
		);
	}
}
