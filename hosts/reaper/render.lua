local home = os.getenv("VIBEVST_HOME")
local outdir = os.getenv("VIBEVST_REAPER_OUT")
local source_path = os.getenv("VIBEVST_SOURCE")
local effect_input = os.getenv("VIBEVST_EFFECT_INPUT")
local program_name = os.getenv("VIBEVST_PROGRAM")
local log = io.open(outdir .. "/reaper.log", "w")
local function say(text) log:write(text, "\n") log:flush() end

local function decode64(data)
  local alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
  data = data:gsub("[^" .. alphabet .. "=]", "")
  return (data:gsub(".", function(c)
    if c == "=" then return "" end
    local bits, value = "", alphabet:find(c) - 1
    for i = 6, 1, -1 do bits = bits .. (value % 2 ^ i - value % 2 ^ (i - 1) > 0 and "1" or "0") end
    return bits
  end):gsub("%d%d%d?%d?%d?%d?%d?%d?", function(byte)
    if #byte ~= 8 then return "" end
    local n = 0
    for i = 1, 8 do n = n + (byte:sub(i, i) == "1" and 2 ^ (8 - i) or 0) end
    return string.char(n)
  end))
end

local function read(path)
  local f = io.open(path, "r")
  if not f then return nil end
  local text = f:read("a")
  f:close()
  return text
end

local function finish(code)
  say("exit " .. code)
  reaper.Main_SaveProjectEx(0, outdir .. "/VibeVST test.rpp", 0)
  reaper.Main_OnCommand(40004, 0)
end

reaper.GetSetProjectInfo(0, "PROJECT_SRATE", 48000, true)
reaper.GetSetProjectInfo(0, "PROJECT_SRATE_USE", 1, true)
reaper.SetCurrentBPM(0, 120, false)
reaper.InsertTrackAtIndex(0, true)
local track = reaper.GetTrack(0, 0)
local class = effect_input and "VST3:VibeVST Effect (VibeVST)" or "VST3i:VibeVST Instrument (VibeVST)"
local fx = reaper.TrackFX_AddByName(track, class, false, -1)
say("fx index " .. fx)
if fx < 0 then return finish(1) end
local _, fxname = reaper.TrackFX_GetFXName(track, fx, "")
say("fx name " .. fxname .. ", params " .. reaper.TrackFX_GetNumParams(track, fx))

if effect_input then
  reaper.SetOnlyTrackSelected(track)
  reaper.SetEditCurPos(0, false, false)
  reaper.InsertMedia(effect_input, 0)
  local item = reaper.GetTrackMediaItem(track, 0)
  reaper.SetMediaItemInfo_Value(item, "D_FADEINLEN", 0)
  reaper.SetMediaItemInfo_Value(item, "D_FADEOUTLEN", 0)
  reaper.SetMediaItemInfo_Value(item, "D_FADEINLEN_AUTO", 0)
  reaper.SetMediaItemInfo_Value(item, "D_FADEOUTLEN_AUTO", 0)
  say("audio item length " .. reaper.GetMediaItemInfo_Value(item, "D_LENGTH"))
else
  local item = reaper.CreateNewMIDIItemInProj(track, 0, 4, false)
  local take = reaper.GetActiveTake(item)
  local function note(pitch, from, to)
    reaper.MIDI_InsertNote(take, false, false,
      reaper.MIDI_GetPPQPosFromProjTime(take, from),
      reaper.MIDI_GetPPQPosFromProjTime(take, to), 0, pitch, 127, true)
  end
  for _, p in ipairs({48, 55, 60, 64}) do note(p, 0, 1.5) end
  for _, p in ipairs({45, 52, 57, 60}) do note(p, 1.5, 3.0) end
  note(72, 0.75, 1.0)
  note(76, 2.25, 2.5)
  reaper.MIDI_Sort(take)
end

local _, chunk = reaper.TrackFX_GetNamedConfigParm(track, fx, "vst_chunk")
local state = decode64(chunk or "")
local entry = state:match('"entry"%s*:%s*"([^"]+)"')
say("entry " .. tostring(entry))
if not entry then say("state " .. state) return finish(2) end
local status_path = entry:gsub("%.vibe$", ".status.json")
say("default program status: " .. tostring(read(status_path)))

local supersaw = read(source_path)
local f = io.open(entry, "w")
f:write(supersaw)
f:close()
local saved_at = reaper.time_precise()

local function wait_for_reload()
  local status = read(status_path) or ""
  if status:find('"program"%s*:%s*"' .. program_name .. '"') and status:find('"health"%s*:%s*"playing"') then
    say(string.format("reloaded after %.0f ms", (reaper.time_precise() - saved_at) * 1000))
    if effect_input then reaper.TrackFX_SetParamNormalized(track, fx, 0, 0.5) end
    for index = 0, 2 do
      local _, name = reaper.TrackFX_GetParamName(track, fx, index, "")
      local _, value = reaper.TrackFX_GetFormattedParamValue(track, fx, index, "")
      say("param " .. index .. " " .. name .. " = " .. value)
    end
    reaper.GetSetProjectInfo_String(0, "RENDER_FILE", outdir, true)
    reaper.GetSetProjectInfo_String(0, "RENDER_PATTERN", "reaper", true)
    reaper.GetSetProjectInfo_String(0, "RENDER_FORMAT", "ZXZhd0AAAQ==", true)
    reaper.GetSetProjectInfo(0, "RENDER_SRATE", 48000, true)
    reaper.GetSetProjectInfo(0, "RENDER_CHANNELS", 2, true)
    reaper.GetSetProjectInfo(0, "RENDER_SETTINGS", 0, true)
    reaper.GetSetProjectInfo(0, "RENDER_BOUNDSFLAG", 0, true)
    reaper.GetSetProjectInfo(0, "RENDER_STARTPOS", 0, true)
    reaper.GetSetProjectInfo(0, "RENDER_ENDPOS", effect_input and 3 or 4, true)
    reaper.GetSetProjectInfo(0, "RENDER_TAILFLAG", 0, true)
    reaper.GetSetProjectInfo(0, "RENDER_DITHER", 0, true)
    os.remove(outdir .. "/reaper.wav")
    reaper.Main_OnCommand(42230, 0)
    say("rendered")
    return finish(0)
  end
  if reaper.time_precise() - saved_at > 10 then
    say("no reload: " .. status)
    return finish(3)
  end
  reaper.defer(wait_for_reload)
end
reaper.defer(wait_for_reload)
