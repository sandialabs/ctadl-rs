-- Named functions calling a closure held in a local they borrow: one bound to
-- an anonymous function at chunk level, one returned by a call, and one local
-- to an enclosing function. Each call reaches the closure, so the tainted
-- argument reaches its sink.

local function source()
  return io.read()
end

local function sink(x)
  print(x)
end

local function make_handler()
  return function(x)
    sink(x)
  end
end

local cb = function(x)
  sink(x)
end
local handler = make_handler()

local function run()
  cb(source())
  handler(source())
end

local function outer()
  local k = function(x)
    sink(x)
  end
  local function inner()
    k(source())
  end
  inner()
end

run()
outer()
