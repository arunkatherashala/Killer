x = 12345
counts = {}
400000.times do
  x = (x * 1664525 + 1013904223) % 4294967296
  w = "word" + (x % 5000).to_s
  if counts.key?(w) then counts[w] += 1 else counts[w] = 1 end
end
best = 0; total = 0
counts.each_key { |k| total += counts[k]; best = counts[k] if counts[k] > best }
puts counts.size
puts total
puts best
