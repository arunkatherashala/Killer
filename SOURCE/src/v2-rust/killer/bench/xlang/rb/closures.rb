def make_adder(k) = ->(x) { x + k }
add5 = make_adder(5)
s = 0
i = 0
while i < 1000000
  s = add5.(s); i += 1
end
puts s
def compose(f, g) = ->(x) { f.(g.(x)) }
h = compose(add5, make_adder(3))
t = 0
300000.times { |j| t = t + h.(j) % 7 }
puts t
