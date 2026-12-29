-- Stands in for Hyprland's `hl` API so the user's real config can be evaluated
-- without a compositor: every bind is recorded with what it runs and where it
-- was written, and nothing the config asks for is ever carried out.
local record = { binds = {}, config = {}, errors = {} }

-- Reading a config must never change the machine. Conditions that shell out see
-- "command failed"; the live bind list fills in whatever that hides.
local real_open = io.open
io.popen = function() return nil, "disabled while reading config" end
io.open = function(path, mode)
  if mode and mode:find("[wa+]") then return nil, "read-only while reading config" end
  return real_open(path, mode)
end
io.output, io.write = function() end, function() end
os.execute = function() return nil, "exit", 1 end
os.remove = function() return nil, "disabled" end
os.rename, os.tmpname = os.remove, os.remove
os.exit = function() error("config called os.exit") end
package.loadlib = nil
package.cpath = ""
print = function() end

local function literal(v)
  local t = type(v)
  if t == "string" then return string.format("%q", v):gsub("\\\n", "\\n")
  elseif t == "number" or t == "boolean" then return tostring(v)
  elseif t == "table" then
    if v.__expr then return v.__expr end
    local parts, n, keys = {}, #v, {}
    for i = 1, n do parts[#parts + 1] = literal(v[i]) end
    for k in pairs(v) do
      if not (math.type(k) == "integer" and k >= 1 and k <= n) then keys[#keys + 1] = k end
    end
    table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
    for _, k in ipairs(keys) do
      local name = type(k) == "string" and k:match("^[%a_][%w_]*$") and k or "[" .. literal(k) .. "]"
      parts[#parts + 1] = name .. " = " .. literal(v[k])
    end
    return "{ " .. table.concat(parts, ", ") .. " }"
  end
  return "nil"
end

-- hl.dsp.window.close() and friends become the text of the call itself, which
-- the running compositor can be handed back verbatim.
local function dispatcher(path)
  return setmetatable({}, {
    __index = function(_, key) return dispatcher(path .. "." .. key) end,
    __call = function(_, ...)
      local args, out = table.pack(...), {}
      for i = 1, args.n do out[i] = literal(args[i]) end
      local command
      if path == "hl.dsp.exec_cmd" and type(args[1]) == "string" and args[2] == nil then command = args[1] end
      return { __expr = path .. "(" .. table.concat(out, ", ") .. ")", __command = command }
    end,
  })
end

local trial -- set while a bound function is being tried out

-- Anything else in the API: callable, indexable, and does nothing. A bound
-- function that touches one (a timer it started earlier, say) does more than
-- its dispatches show, so only pressing the keys reproduces it.
local inert
inert = setmetatable({}, {
  __index = function() return inert end,
  __call = function()
    if trial then trial.live = true end
    return inert
  end,
})

local function normalize(keys)
  local parts = {}
  for part in tostring(keys):gmatch("[^+]+") do
    parts[#parts + 1] = part:match("^%s*(.-)%s*$")
  end
  local key = table.remove(parts) or ""
  local mods = 0
  local bits = { SHIFT = 1, CAPS = 2, CTRL = 4, CONTROL = 4, ALT = 8, MOD1 = 8, MOD2 = 16, MOD3 = 32, SUPER = 64, WIN = 64, LOGO = 64, MOD4 = 64, META = 64, MOD5 = 128 }
  for _, m in ipairs(parts) do mods = mods | (bits[m:upper()] or 0) end
  return mods, key
end

local function where()
  for level = 3, 40 do
    local info = debug.getinfo(level, "Sl")
    if not info then break end
    if info.source:sub(1, 1) == "@" and not info.source:find("/default/hypr/helpers.lua", 1, true) then
      return info.source:sub(2), info.currentline
    end
  end
  return "", 0
end

local api = {}

function api.bind(keys, action, opts)
  opts = opts or {}
  local mods, key = normalize(keys)
  local file, line = where()
  local entry = {
    mods = mods, key = key, action = action, file = file, line = line,
    description = opts.description or opts.desc or "",
    release = opts.release == true, mouse = opts.mouse == true or key:find("^mouse") ~= nil,
  }
  record.binds[#record.binds + 1] = entry
  local handle = { remove = function() entry.dead = true end }
  handle.unbind = handle.remove
  return setmetatable(handle, { __index = function() return function() end end })
end

function api.unbind(keys)
  local mods, key = normalize(keys)
  for _, b in ipairs(record.binds) do
    if b.mods == mods and b.key:lower() == key:lower() then b.dead = true end
  end
end

function api.config(options)
  local function walk(prefix, t)
    for k, v in pairs(t) do
      local name = prefix .. tostring(k)
      if type(v) == "table" and next(v) ~= nil and #v == 0 then walk(name .. ".", v)
      else record.config[name] = type(v) == "string" and v or literal(v) end
    end
  end
  if type(options) == "table" then walk("", options) end
end

function api.dispatch(d)
  if not trial then return end
  if type(d) == "table" and d.__expr then trial[#trial + 1] = d else trial.live = true end
end

function api.exec_cmd(command, rules)
  if trial then trial[#trial + 1] = api.dsp.exec_cmd(command, rules) end
end

api.dsp = dispatcher("hl.dsp")
api.version = function() return "0.57.0" end

hl = setmetatable(api, {
  __index = function(_, key)
    if key == "is_key_down" or key:find("^get_") then
      return function()
        if trial then trial.live = true end
        if key == "is_key_down" then return false end
        return key:find("s$") and {} or nil
      end
    end
    return inert
  end,
})

-- What does this bind run? Returns kind, text.
local function resolve(action)
  if type(action) == "table" and action.__expr then
    if action.__command then return "exec", action.__command end
    return "dispatch", action.__expr
  end
  if type(action) ~= "function" then return "press", "" end
  if o and o.bind_commands and o.bind_commands[action] then return "exec", o.bind_commands[action] end
  if o and o.bind_expressions and o.bind_expressions[action] then return "dispatch", o.bind_expressions[action] end
  trial = {}
  local ok = pcall(action)
  local seen = trial
  trial = nil
  if ok and not seen.live and #seen == 1 then return resolve(seen[1]) end
  return "press", ""
end

function __handsfree_finish()
  local out = {}
  for _, b in ipairs(record.binds) do
    if not b.dead then
      b.kind, b.text = resolve(b.action)
      b.action = nil
      out[#out + 1] = b
    end
  end
  return out, record.config
end
