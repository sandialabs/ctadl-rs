-- A closure calls the callback its enclosing function captured, not the file's
-- function of the same name: the taint reaches the sink only through the
-- captured `cb`, which passes it on; the file's `cb` drops it.

local function source()
  return io.read()
end

local function sink(x)
  print(x)
end

local function apply(cb)
  return function(v)
    return cb(v)
  end
end

local function main()
  local f = apply(function(x) return x end)
  sink(f(source()))
end

local function cb(x)
  return "constant"
end

main()
