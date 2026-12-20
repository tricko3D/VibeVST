local here = debug.getinfo(1, "S").source:match("^@(.*/)")
local parts = dofile(here .. "parts.lua")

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

local plan = {
  {track = "VibeVST Lead", program = "lead.vibe", notes = parts.lead},
  {track = "VibeVST Bass", program = "bass.vibe", notes = parts.bass},
  {track = "VibeVST Drums", program = "drums.vibe", notes = parts.drums},
}

local bars = 8
local results = {}
reaper.Undo_BeginBlock()
reaper.PreventUIRefresh(1)
for _, step in ipairs(plan) do
  local index = reaper.CountTracks(0)
  reaper.InsertTrackAtIndex(index, true)
  local track = reaper.GetTrack(0, index)
  reaper.GetSetMediaTrackInfo_String(track, "P_NAME", step.track, true)
  local fx = reaper.TrackFX_AddByName(track, "VST3i:VibeVST Instrument (VibeVST)", false, -1)
  local entry = ""
  if fx >= 0 then
    local _, chunk = reaper.TrackFX_GetNamedConfigParm(track, fx, "vst_chunk")
    entry = decode64(chunk or ""):match('"entry"%s*:%s*"([^"]+)"') or ""
    if entry ~= "" then write(entry, read(here .. step.program)) end
  end
  local item = reaper.CreateNewMIDIItemInProj(track, 0, bars * 4, true)
  local take = reaper.GetActiveTake(item)
  reaper.GetSetMediaItemTakeInfo_String(take, "P_NAME", step.track:gsub("VibeVST ", ""), true)
  for _, note in ipairs(step.notes) do
    local pitch, start, length, velocity = note[1], note[2], note[3], note[4]
    reaper.MIDI_InsertNote(take, false, false,
      reaper.MIDI_GetPPQPosFromProjQN(take, start),
      reaper.MIDI_GetPPQPosFromProjQN(take, start + length), 0, pitch, velocity, true)
  end
  reaper.MIDI_Sort(take)
  local _, count = reaper.MIDI_CountEvts(take)
  results[#results + 1] = string.format('{"track":%q,"fx":%d,"entry":%q,"notes":%d}', step.track, fx, entry, count)
end
local loop_end = reaper.TimeMap2_QNToTime(0, bars * 4)
reaper.GetSet_LoopTimeRange(true, true, 0, loop_end, false)
reaper.GetSetRepeat(1)
reaper.SetEditCurPos(0, true, false)
reaper.PreventUIRefresh(-1)
reaper.TrackList_AdjustWindows(false)
reaper.UpdateArrange()
reaper.Undo_EndBlock("Add VibeVST lead, bass and drums", -1)
write(here .. "result.json", "[" .. table.concat(results, ",") .. "]\n")
