-- A chunk-level local read in a named function. The chunk and the function
-- share the one variable, so the tainted value written at chunk level reaches
-- the sink inside the function.

local function source()
  return io.read()
end

local function sink(x)
  print(x)
end

local c = source()

local function leak()
  sink(c)
end

leak()
