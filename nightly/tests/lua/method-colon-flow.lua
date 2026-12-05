-- Method call sugar. `obj:pipe(x)` passes obj as an implicit self plus x. The
-- wrapper stores the tainted argument on itself and hands it back, exercising the
-- colon-call desugaring end to end.

local function source()
  return io.read()
end

local function sink(x)
  print(x)
end

local Wrapper = {}
Wrapper.__index = Wrapper

function Wrapper.new()
  return setmetatable({ payload = nil }, Wrapper)
end

function Wrapper:store(x)
  self.payload = x
  return self
end

function Wrapper:reveal()
  return self.payload
end

local function main()
  local w = Wrapper.new()
  w:store(source())
  sink(w:reveal())
end

main()

-- An object an external module's constructor makes is no Wrapper, so its
-- read() is not Wrapper's and the source does not reach the sink.
function Wrapper:read()
  return source()
end

local function external()
  local buf = require("string.buffer").new()
  sink(buf:read())
end

external()

-- Nor is a method call on the external module table itself a call of a
-- project constructor, so its object holds no Reader's data.
local Reader = {}
Reader.__index = Reader

function Reader.new()
  return setmetatable({ data = source() }, Reader)
end

local function external_module()
  local buffer = require("string.buffer")
  sink(buffer:new().data)
end

external_module()
