a = (0...500000).map { |i| i * 2 }
b = a.select { |x| x % 3 == 0 }.map { |x| x + 1 }
c = b.map { |x| x.to_s }
d = (0...200000).map { |i| [i, i * i] }
puts a.size
puts b.size
puts c.size
puts d[1999][1]
puts b.sum
