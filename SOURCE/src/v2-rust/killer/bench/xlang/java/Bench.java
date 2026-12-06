import java.util.*;
import java.util.function.*;

public class Bench {
    static long fib(long n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

    static LongUnaryOperator makeAdder(long k) { return x -> x + k; }

    static final class Counter {
        long n = 0, step;
        Counter(long step) { this.step = step; }
        void inc() { n = n + step; }
        long get() { return n; }
    }

    public static void main(String[] args) {
        switch (args[0]) {
            case "fib" -> System.out.println(fib(30));
            case "closures" -> {
                LongUnaryOperator add5 = makeAdder(5);
                long s = 0;
                for (int i = 0; i < 1000000; i++) s = add5.applyAsLong(s);
                System.out.println(s);
                LongUnaryOperator g = makeAdder(3);
                LongUnaryOperator h = x -> add5.applyAsLong(g.applyAsLong(x));
                long t = 0;
                for (int i = 0; i < 300000; i++) t = t + h.applyAsLong(i) % 7;
                System.out.println(t);
            }
            case "dict_ops" -> {
                HashMap<String, Long> d = new HashMap<>();
                for (long i = 0; i < 200000; i++) d.put("key" + i, i);
                long s = 0;
                for (long i = 0; i < 200000; i++) s += d.get("key" + i);
                for (long i = 0; i < 200000; i += 2) d.remove("key" + i);
                System.out.println(s);
                System.out.println(d.keySet().size());
                HashMap<Long, Long> n = new HashMap<>();
                for (long i = 0; i < 200000; i++) n.put(i, i * 2);
                long t = 0;
                for (long i = 0; i < 200000; i++) t += n.get(i);
                System.out.println(t);
            }
            case "obj_methods" -> {
                Counter c = new Counter(2);
                for (int i = 0; i < 1000000; i++) c.inc();
                System.out.println(c.get());
                ArrayList<Counter> objs = new ArrayList<>();
                for (int i = 0; i < 100000; i++) objs.add(new Counter(i));
                long t = 0;
                for (Counter o : objs) { o.inc(); t += o.get(); }
                System.out.println(t);
            }
            case "str_concat" -> {
                // idiomatic StringBuilder (naive String + is quadratic in Java)
                StringBuilder s = new StringBuilder();
                for (int i = 0; i < 200000; i++) s.append("x");
                StringBuilder t = new StringBuilder();
                for (int i = 0; i < 100000; i++) t.append(i).append(",");
                System.out.println(s.length());
                System.out.println(t.length());
            }
            case "sorted_key" -> {
                ArrayList<Long> a = new ArrayList<>();
                long x = 7;
                for (int i = 0; i < 150000; i++) {
                    x = (x * 1664525 + 1013904223) % 4294967296L;
                    a.add(x % 1000003);
                }
                ArrayList<Long> b = new ArrayList<>(a);
                b.sort(Comparator.comparingLong(v -> (v * 31) % 1000003));
                System.out.println(b.get(0));
                System.out.println(b.get(1000));
                System.out.println(b.get(b.size() - 1));
            }
            case "word_freq" -> {
                long x = 12345;
                HashMap<String, Long> counts = new HashMap<>();
                for (int i = 0; i < 400000; i++) {
                    x = (x * 1664525 + 1013904223) % 4294967296L;
                    String w = "word" + (x % 5000);
                    if (counts.containsKey(w)) counts.put(w, counts.get(w) + 1); else counts.put(w, 1L);
                }
                long best = 0, total = 0;
                for (String k : counts.keySet()) { total += counts.get(k); if (counts.get(k) > best) best = counts.get(k); }
                System.out.println(counts.size());
                System.out.println(total);
                System.out.println(best);
            }
            case "nested_data" -> {
                ArrayList<HashMap<String, Object>> rows = new ArrayList<>();
                for (long i = 0; i < 100000; i++) {
                    HashMap<String, Object> r = new HashMap<>();
                    r.put("id", i); r.put("name", "user" + i); r.put("score", i % 97);
                    r.put("tags", new ArrayList<>(List.of(i % 3, i % 5)));
                    rows.add(r);
                }
                long total = 0, cnt = 0;
                for (HashMap<String, Object> r : rows) {
                    @SuppressWarnings("unchecked") ArrayList<Long> tags = (ArrayList<Long>) r.get("tags");
                    total = total + (Long) r.get("score") + tags.get(1);
                    if (r.get("name").equals("user500")) cnt++;
                }
                System.out.println(total);
                System.out.println(cnt);
                HashMap<String, ArrayList<Object>> groups = new HashMap<>();
                for (HashMap<String, Object> r : rows) {
                    String k = "s" + r.get("score");
                    if (groups.containsKey(k)) groups.get(k).add(r.get("id"));
                    else { ArrayList<Object> l = new ArrayList<>(); l.add(r.get("id")); groups.put(k, l); }
                }
                System.out.println(groups.keySet().size());
                System.out.println(groups.get("s5").size());
            }
            case "list_comp" -> {
                ArrayList<Long> a = new ArrayList<>();
                for (long i = 0; i < 500000; i++) a.add(i * 2);
                ArrayList<Long> b = new ArrayList<>();
                for (long x : a) if (x % 3 == 0) b.add(x + 1);
                ArrayList<String> c = new ArrayList<>();
                for (long x : b) c.add(Long.toString(x));
                ArrayList<long[]> d = new ArrayList<>();
                for (long i = 0; i < 200000; i++) d.add(new long[]{i, i * i});
                long sum = 0;
                for (long x : b) sum += x;
                System.out.println(a.size());
                System.out.println(b.size());
                System.out.println(c.size());
                System.out.println(d.get(1999)[1]);
                System.out.println(sum);
            }
            default -> throw new IllegalArgumentException(args[0]);
        }
    }
}
