d = {}
200000.times { |i| d["key" + i.to_s] = i }
s = 0
200000.times { |i| s += d["key" + i.to_s] }
(0...200000).step(2) { |i| d.delete("key" + i.to_s) }
puts s
puts d.keys.size
n = {}
200000.times { |i| n[i] = i * 2 }
t = 0
200000.times { |i| t += n[i] }
puts t
