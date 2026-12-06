a = []
x = 7
150000.times do
  x = (x * 1664525 + 1013904223) % 4294967296
  a << x % 1000003
end
b = a.sort_by.with_index { |v, i| [(v * 31) % 1000003, i] }
puts b[0]
puts b[1000]
puts b[-1]
