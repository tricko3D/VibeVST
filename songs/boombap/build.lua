local here = debug.getinfo(1, "S").source:match("^@(.*/)")
local setup = dofile(here .. "setup.lua")
local parts = dofile(here .. "parts.lua")

local INSTRUMENT = "VST3i:VibeVST Instrument (VibeVST)"
local EFFECT = "VST3:VibeVST Effect (VibeVST)"
local COLORS = {
  Drums = {150, 70, 60}, Kick = {170, 80, 70}, Snare = {170, 80, 70}, Hats = {170, 80, 70},
  ["Upright Bass"] = {60, 90, 150}, ["Acoustic Guitar"] = {190, 130, 60},
  Rhodes = {120, 80, 150}, Vibraphone = {60, 150, 140}, Room = {110, 110, 110},
}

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
  local file = io.open(path, "r")
  if not file then return nil end
  local text = file:read("a")
  file:close()
  return text
end

local function write(path, text)
  local file = assert(io.open(path, "w"))
  file:write(text)
  file:close()
end

local function program_name(source)
  for line in source:gmatch("[^\n]+") do
    local name = line:match("^instrument%s+([%w_]+)") or line:match("^effect%s+([%w_]+)")
    if name then return name end
  end
end

local function entry_of(track, fx)
  local _, chunk = reaper.TrackFX_GetNamedConfigParm(track, fx, "vst_chunk")
  return decode64(chunk or ""):match('"entry"%s*:%s*"([^"]+)"')
end

local installed = {}

local function install(track, kind, program, label)
  local fx = reaper.TrackFX_AddByName(track, kind == "instrument" and INSTRUMENT or EFFECT, false, -1)
  local entry = fx >= 0 and entry_of(track, fx) or nil
  local source = read(here .. program)
  if entry then write(entry, source) end
  installed[#installed + 1] = {label = label, fx = fx, entry = entry or "", program = program_name(source)}
end

local render_dir = (read(here .. "render.txt") or ""):match("^%s*(.-)%s*$")
local qn_end = parts.bars * 4

reaper.Main_OnCommand(40859, 0)
reaper.Undo_BeginBlock()
reaper.PreventUIRefresh(1)
reaper.SetCurrentBPM(0, parts.tempo, false)

local tracks = {}
for index, spec in ipairs(setup.tracks) do
  reaper.InsertTrackAtIndex(index - 1, true)
  local track = reaper.GetTrack(0, index - 1)
  tracks[spec.name] = track
  reaper.GetSetMediaTrackInfo_String(track, "P_NAME", spec.name, true)
  reaper.SetMediaTrackInfo_Value(track, "D_VOL", spec.volume)
  reaper.SetMediaTrackInfo_Value(track, "I_FOLDERDEPTH", spec.folder)
  local color = COLORS[spec.name]
  if color then
    reaper.SetMediaTrackInfo_Value(track, "I_CUSTOMCOLOR", reaper.ColorToNative(color[1], color[2], color[3]) | 0x1000000)
  end
  install(track, spec.kind, spec.program, spec.name)
  if spec.part then
    local item = reaper.CreateNewMIDIItemInProj(track, 0, qn_end, true)
    local take = reaper.GetActiveTake(item)
    reaper.GetSetMediaItemTakeInfo_String(take, "P_NAME", spec.name, true)
    for _, note in ipairs(parts[spec.part]) do
      local pitch, first, last, velocity = note[1], note[2], note[3], note[4]
      reaper.MIDI_InsertNote(take, false, false,
        reaper.MIDI_GetPPQPosFromProjQN(take, first / parts.division),
        reaper.MIDI_GetPPQPosFromProjQN(take, last / parts.division), 0, pitch, velocity, true)
    end
    reaper.MIDI_Sort(take)
  end
end

for _, spec in ipairs(setup.tracks) do
  if spec.reverb then
    local source = tracks[spec.name]
    local send = reaper.CreateTrackSend(source, tracks.Room)
    reaper.SetTrackSendInfo_Value(source, 0, send, "I_SENDMODE", 0)
    reaper.SetTrackSendInfo_Value(source, 0, send, "D_VOL", spec.reverb)
  end
end

install(reaper.GetMasterTrack(0), "effect", setup.master, "Master")

reaper.GetSetRepeat(0)
reaper.SetEditCurPos(0, true, false)
reaper.PreventUIRefresh(-1)
reaper.TrackList_AdjustWindows(false)
reaper.UpdateArrange()
reaper.Undo_EndBlock("Add VibeVST boom bap song", -1)

local function status_of(entry)
  return read((entry:gsub("%.vibe$", ".status.json"))) or ""
end

local function all_playing()
  for _, item in ipairs(installed) do
    local status = status_of(item.entry)
    if not (status:find('"program"%s*:%s*"' .. item.program .. '"') and status:find('"health"%s*:%s*"playing"')) then
      return false
    end
  end
  return true
end

local function finish(rendered)
  local lines = {}
  for _, item in ipairs(installed) do
    local count = 0
    local track = tracks[item.label]
    if track and reaper.CountTrackMediaItems(track) > 0 then
      local _, notes = reaper.MIDI_CountEvts(reaper.GetActiveTake(reaper.GetTrackMediaItem(track, 0)))
      count = notes
    end
    local status = status_of(item.entry)
    local health = status:match('"health"%s*:%s*"(%a+)"') or "unknown"
    lines[#lines + 1] = string.format('{"track":%q,"fx":%d,"program":%q,"health":%q,"notes":%d,"entry":%q}',
      item.label, item.fx, item.program or "", health, count, item.entry)
  end
  write(here .. "result.json", '{"rendered":' .. tostring(rendered) .. ',"tracks":[' .. table.concat(lines, ",") .. "]}\n")
  if read(here .. "quit.txt") then
    reaper.Main_SaveProjectEx(0, here .. "boombap.rpp", 0)
    reaper.Main_OnCommand(40004, 0)
  end
end

local started = reaper.time_precise()
local function wait_then_render()
  if all_playing() then
    if render_dir ~= "" then
      reaper.GetSetProjectInfo_String(0, "RENDER_FILE", render_dir, true)
      local stems = read(here .. "stems.txt") ~= nil
      reaper.GetSetProjectInfo_String(0, "RENDER_PATTERN", stems and "stem-$track" or "boombap-reaper", true)
      reaper.GetSetProjectInfo_String(0, "RENDER_FORMAT", "ZXZhd0AAAQ==", true)
      reaper.GetSetProjectInfo(0, "RENDER_SRATE", setup.rate, true)
      reaper.GetSetProjectInfo(0, "RENDER_CHANNELS", 2, true)
      reaper.GetSetProjectInfo(0, "RENDER_SETTINGS", stems and 1 or 0, true)
      if stems then
        for index = 0, reaper.CountTracks(0) - 1 do
          reaper.SetTrackSelected(reaper.GetTrack(0, index), true)
        end
      end
      reaper.GetSetProjectInfo(0, "RENDER_BOUNDSFLAG", 0, true)
      reaper.GetSetProjectInfo(0, "RENDER_STARTPOS", 0, true)
      reaper.GetSetProjectInfo(0, "RENDER_ENDPOS", reaper.TimeMap2_QNToTime(0, qn_end), true)
      reaper.GetSetProjectInfo(0, "RENDER_TAILFLAG", 0, true)
      reaper.GetSetProjectInfo(0, "RENDER_DITHER", 0, true)
      os.remove(render_dir .. "/boombap-reaper.wav")
      reaper.Main_OnCommand(42230, 0)
      reaper.SetEditCurPos(0, true, false)
    end
    return finish(render_dir ~= "")
  end
  if reaper.time_precise() - started > 20 then
    return finish(false)
  end
  reaper.defer(wait_then_render)
end
reaper.defer(wait_then_render)
