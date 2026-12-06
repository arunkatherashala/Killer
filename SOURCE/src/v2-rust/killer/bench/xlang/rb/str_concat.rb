s = ""
200000.times { s = s + "x" }
t = ""
100000.times { |i| t += i.to_s + "," }
puts s.size
puts t.size
