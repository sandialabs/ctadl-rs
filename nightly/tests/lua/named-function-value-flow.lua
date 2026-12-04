-- A `local function` used as a value is a pointer to that function: a call
-- through the value reaches its body, whether the function is a chunk local
-- another function borrows, a local of the caller, or a local the caller
-- gets back from another function.

local function source()
  return io.read()
end

local function sink(x)
  print(x)
end

local function apply(g, v)
  return g(v)
end

local function pass(x)
  return x
end

local function make()
  local function forward(x)
    sink(x)
  end
  return forward
end

local function main()
  sink(apply(pass, source()))
  local function inner(y)
    return y
  end
  sink(apply(inner, source()))
  local fwd = make()
  fwd(source())
end

main()
