rows = []
100000.times { |i| rows << {"id" => i, "name" => "user" + i.to_s, "score" => i % 97, "tags" => [i % 3, i % 5]} }
total = 0; cnt = 0
rows.each { |r| total += r["score"] + r["tags"][1]; cnt += 1 if r["name"] == "user500" }
puts total
puts cnt
groups = {}
rows.each do |r|
  k = "s" + r["score"].to_s
  if groups.key?(k) then groups[k] << r["id"] else groups[k] = [r["id"]] end
end
puts groups.keys.size
puts groups["s5"].size
