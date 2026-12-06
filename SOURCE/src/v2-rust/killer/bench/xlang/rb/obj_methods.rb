class Counter
  def initialize(step); @n = 0; @step = step; end
  def inc; @n = @n + @step; end
  def get; @n; end
end
c = Counter.new(2)
1000000.times { c.inc }
puts c.get
objs = []
100000.times { |i| objs << Counter.new(i) }
t = 0
objs.each { |o| o.inc; t += o.get }
puts t
