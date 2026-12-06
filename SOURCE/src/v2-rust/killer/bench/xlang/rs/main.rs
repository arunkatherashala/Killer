use std::collections::HashMap;

fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }

fn make_adder(k: i64) -> Box<dyn Fn(i64) -> i64> { Box::new(move |x| x + k) }

struct Counter { n: i64, step: i64 }
impl Counter {
    fn new(step: i64) -> Self { Counter { n: 0, step } }
    fn inc(&mut self) { self.n += self.step; }
    fn get(&self) -> i64 { self.n }
}

enum V { I(i64), S(String), L(Vec<i64>) }

fn main() {
    let arg = std::env::args().nth(1).unwrap();
    match arg.as_str() {
        "fib" => println!("{}", fib(std::hint::black_box(30))),
        "closures" => {
            let add5 = make_adder(5);
            let mut s = 0;
            for _ in 0..1000000 { s = add5(std::hint::black_box(s)); }
            println!("{}", s);
            let g = make_adder(3);
            let h: Box<dyn Fn(i64) -> i64> = Box::new(move |x| add5(g(x)));
            let mut t = 0;
            for i in 0..300000 { t += h(i) % 7; }
            println!("{}", t);
        }
        "dict_ops" => {
            let mut d: HashMap<String, i64> = HashMap::new();
            for i in 0..200000 { d.insert(format!("key{}", i), i); }
            let mut s = 0;
            for i in 0..200000 { s += d[&format!("key{}", i)]; }
            for i in (0..200000).step_by(2) { d.remove(&format!("key{}", i)); }
            println!("{}", s);
            println!("{}", d.keys().count());
            let mut n: HashMap<i64, i64> = HashMap::new();
            for i in 0..200000 { n.insert(i, i * 2); }
            let mut t = 0;
            for i in 0..200000 { t += n[&i]; }
            println!("{}", t);
        }
        "obj_methods" => {
            let mut c = Counter::new(2);
            for _ in 0..1000000 { std::hint::black_box(&mut c).inc(); }
            println!("{}", c.get());
            let mut objs: Vec<Counter> = (0..100000).map(Counter::new).collect();
            let mut t = 0;
            for o in objs.iter_mut() { o.inc(); t += o.get(); }
            println!("{}", t);
        }
        "str_concat" => {
            let mut s = String::new();
            for _ in 0..200000 { s.push('x'); }
            let mut t = String::new();
            for i in 0..100000 { t.push_str(&i.to_string()); t.push(','); }
            println!("{}", s.len());
            println!("{}", t.len());
        }
        "sorted_key" => {
            let mut a = Vec::new();
            let mut x: i64 = 7;
            for _ in 0..150000 { x = (x * 1664525 + 1013904223) % 4294967296; a.push(x % 1000003); }
            let mut b = a.clone();
            b.sort_by_key(|v| (v * 31) % 1000003);
            println!("{}", b[0]);
            println!("{}", b[1000]);
            println!("{}", b[b.len() - 1]);
        }
        "word_freq" => {
            let mut x: i64 = 12345;
            let mut counts: HashMap<String, i64> = HashMap::new();
            for _ in 0..400000 {
                x = (x * 1664525 + 1013904223) % 4294967296;
                let w = format!("word{}", x % 5000);
                if let Some(c) = counts.get_mut(&w) { *c += 1; } else { counts.insert(w, 1); }
            }
            let (mut best, mut total) = (0, 0);
            for k in counts.keys() { total += counts[k]; if counts[k] > best { best = counts[k]; } }
            println!("{}", counts.len());
            println!("{}", total);
            println!("{}", best);
        }
        "nested_data" => {
            let mut rows: Vec<HashMap<&str, V>> = Vec::new();
            for i in 0..100000i64 {
                let mut r = HashMap::new();
                r.insert("id", V::I(i));
                r.insert("name", V::S(format!("user{}", i)));
                r.insert("score", V::I(i % 97));
                r.insert("tags", V::L(vec![i % 3, i % 5]));
                rows.push(r);
            }
            let (mut total, mut cnt) = (0, 0);
            for r in &rows {
                if let (V::I(sc), V::L(tg)) = (&r["score"], &r["tags"]) { total += sc + tg[1]; }
                if let V::S(n) = &r["name"] { if n == "user500" { cnt += 1; } }
            }
            println!("{}", total);
            println!("{}", cnt);
            let mut groups: HashMap<String, Vec<i64>> = HashMap::new();
            for r in &rows {
                if let (V::I(sc), V::I(id)) = (&r["score"], &r["id"]) {
                    groups.entry(format!("s{}", sc)).or_default().push(*id);
                }
            }
            println!("{}", groups.keys().count());
            println!("{}", groups["s5"].len());
        }
        "list_comp" => {
            let a: Vec<i64> = (0..500000).map(|i| i * 2).collect();
            let b: Vec<i64> = a.iter().filter(|x| *x % 3 == 0).map(|x| x + 1).collect();
            let c: Vec<String> = b.iter().map(|x| x.to_string()).collect();
            let d: Vec<[i64; 2]> = (0..200000).map(|i| [i, i * i]).collect();
            println!("{}", a.len());
            println!("{}", b.len());
            println!("{}", c.len());
            println!("{}", d[1999][1]);
            println!("{}", b.iter().sum::<i64>());
        }
        _ => panic!("{}", arg),
    }
}
