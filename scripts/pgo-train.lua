-- The session `scripts/pgo-train.sh auto` plays to record the PGO profile, run by the client's
-- `WOW_TRAIN` driver (crates/benilla-app/src/dev/train.rs): a lap of Dalaran's ring street on foot and
-- in to the fountain, then a battle on a Havenshire farm, city guards and faction leaders of both
-- sides against Lord Kazzak and each other, every one of them casting, which the character circles
-- and watches. About five minutes, then the client quits.
--
-- It needs a GM account on a server with the AzerothCore command set (`.go xyz`, `.npc add temp`,
-- `.cheat god`, `.die`, `.revive`, `.gm`, `.cast`, `.cast target`, `.cast dest`). It leaves the
-- character in Dalaran, in GM mode, and kills what it summoned; a run that is killed half way
-- leaves its summons standing, and the next run kills them first.

-- Dalaran (map 571). The walk starts at the frame-time spot of docs/METHOD.md, goes round the
-- ring street by its lamp posts and ends at the fountain of Runeweaver Square.
local START = { 5842.4, 595.6, 650.7 }
local LAP = {
  { 5869.2, 611.7, 650.5 }, { 5891.1, 633.7, 647.9 }, { 5892.1, 677.0, 643.7 },
  { 5840.4, 712.3, 641.4 }, { 5807.2, 725.8, 640.9 }, { 5771.7, 722.4, 642.0 },
  { 5745.2, 685.9, 643.9 }, { 5724.6, 666.5, 646.3 }, { 5743.1, 627.0, 648.4 },
  { 5748.4, 591.7, 650.3 }, { 5766.0, 577.7, 650.3 }, { 5794.0, 560.5, 650.8 },
  { 5842.0, 579.1, 652.1 }, { 5842.4, 595.6, 650.7 },
  -- In by the street between the lamps of two house fronts, and the square's own pair.
  { 5854.0, 601.0, 651.0 }, { 5839.0, 612.0, 651.0 }, { 5821.6, 626.2, 649.0 },
}
local FOUNTAIN = { 5804.7, 640.8, 647.6 }

-- Havenshire Farms (map 609): the field the battle is summoned on, how far out we circle it, and
-- for how long.
local FIELD = { 2000.0, -5840.0, 101.0, 609 }
local ORBIT = 22
local FIGHT_SECS = 130
local KAZZAK = 12397
-- Stormwind City Guard, Orgrimmar Grunt, Ironforge Guard, Undercity Guardian, Darnassus Sentinel,
-- Bluffwatcher: character models in gear, three of each faction, hostile to Kazzak and across.
-- PER_SPOT of each, on a ring of six spots: 120.
local GUARDS = { 68, 3296, 5595, 5624, 4262, 3084 }
local PER_SPOT = 20
-- Jaina, Thrall, Tyrande, Sylvanas, Velen, Vol'jin: the casters, whose own scripts throw spells,
-- and who outlast the guards. Each stands with a guard spot of its faction.
local LEADERS = { 4968, 4949, 7999, 10181, 17468, 10540 }
local PER_LEADER = 2
-- What the GM `.cast target` has a summon throw at its victim, one summon every CAST_EVERY
-- seconds: bolts with a missile, novas around the caster, a channel. Fireball, Frostbolt, Shadow
-- Bolt, Chain Lightning, Pyroblast, Starfire, Arcane Explosion, Lightning Bolt, Smite, Wrath,
-- Holy Nova, Arcane Missiles, Frost Nova, Moonfire, Mind Flay, Cone of Cold.
local THROWN = { 133, 116, 686, 421, 11366, 2912, 1449, 403, 585, 5176, 15237, 5143, 122, 8921,
  15407, 120 }
-- What `.cast dest` has one lay on the field's middle, every fifth cast: Blizzard, Rain of Fire,
-- Flamestrike, Death and Decay, Hurricane, Volley.
local LAID = { 10, 5740, 2120, 43265, 16914, 1510 }
local CAST_EVERY = 0.15
-- The instants the GM `.cast` has us throw at our target from the circle, for the combat log of a
-- player's own fight: Moonfire, Shadow Word: Pain, Faerie Fire, Insect Swarm, Devouring Plague,
-- Arcane Explosion.
local SPELLS = { 8921, 589, 770, 5570, 2944, 1449 }

local ours = { [KAZZAK] = true }
for _, entry in ipairs(GUARDS) do
  ours[entry] = true
end
for _, entry in ipairs(LEADERS) do
  ours[entry] = true
end

local clock = 0
local leaving, entered = 0, 0
-- The map the last teleport went to; nil until the first.
local here
-- The fight as the combat log tells it: the summons of ours it named (true, or false once it
-- named their death), their names, their spell events and their deaths.
local tally = { units = {}, names = {}, fighters = 0, spells = 0, died = 0, kazzaks = 0 }

-- A GM command, whispered to ourselves: a ghost's SAY is refused without a reply.
local function gm(command)
  SendChatMessage(command, "WHISPER", nil, UnitName("player"))
end

local function wait(secs)
  coroutine.yield(secs)
end

-- The keys, as a player holds them: W, S, A and D run and turn, Q and E strafe.
local held = {}
local function hold(key, on)
  if (held[key] or false) == on then
    return
  end
  held[key] = on or nil
  if on then
    TrainKeyDown(key)
  else
    TrainKeyUp(key)
  end
end

local function tap(key, secs)
  hold(key, true)
  wait(secs or 0.15)
  hold(key, false)
end

-- Where the keys are steering us: nil, a point to run to (`x`, `y`), or one to circle facing it
-- (`r` yards out, strafing right with `dir` 1, left with -1, standing with 0).
local course

local function release()
  course = nil
  for key in pairs(held) do
    TrainKeyUp(key)
  end
  held = {}
end

-- Steering as a player does, every frame: turn toward the point, and run once roughly facing it
-- or strafe around it at the asked distance. A turn starts past TURN_START radians off the heading
-- and stops inside TURN_STOP. The loading screen lets go of every held key and swallows a press, so
-- a key still wanted is pressed again every half second; a press of a key already down changes
-- nothing.
local TURN_START, TURN_STOP = 0.12, 0.03
local pressedAt = 0
local steerer = CreateFrame("Frame")
steerer:SetScript("OnUpdate", function()
  if clock - pressedAt >= 0.5 then
    pressedAt = clock
    for key in pairs(held) do
      TrainKeyDown(key)
    end
  end
  if not course then
    return
  end
  local px, py, _, facing = TrainPos()
  if not px then
    return
  end
  local dx, dy = course.x - px, course.y - py
  -- Facing is radians from +x toward +y.
  local off = (math.atan2(dy, dx) - facing + math.pi) % (2 * math.pi) - math.pi
  local turn = math.abs(off) > ((held.A or held.D) and TURN_STOP or TURN_START)
  hold("A", turn and off > 0)
  hold("D", turn and off < 0)
  if course.r then
    local far = math.sqrt(dx * dx + dy * dy)
    hold("W", far > course.r + 3 and math.abs(off) < 0.8)
    hold("S", far < course.r - 3)
    hold("E", course.dir > 0)
    hold("Q", course.dir < 0)
  else
    hold("W", math.abs(off) < 0.5)
  end
end)

-- How far we are from a point, in yards over the ground; nil out of the world.
local function away(x, y)
  local px, py = TrainPos()
  return px and math.sqrt((px - x) ^ 2 + (py - y) ^ 2)
end

-- Teleports, and waits out the loading screen when the map changes: the world is left within a
-- few seconds or not at all. A teleport within the map we last went to is a hop.
local function go(x, y, z, map, facing)
  release()
  local left, was = leaving, entered
  gm(string.format(".go xyz %.1f %.1f %.1f %d %.2f", x, y, z, map, facing or 0))
  if map == here then
    wait(1)
    return
  end
  here = map
  local t = 0
  while leaving == left and t < 6 do
    wait(0.25)
    t = t + 0.25
  end
  if leaving ~= left then
    t = 0
    while entered == was and t < 180 do
      wait(0.5)
      t = t + 0.5
    end
    if entered == was then
      error("no world after the teleport to map " .. map)
    end
    wait(5)
  end
  wait(1)
end

-- Runs to a point on the map we are on, jumping now and then, and answers whether it got there on
-- foot. Held up, it jumps, then steps aside each way; a leg that still does not end is a hop.
local function walk(point)
  local x, y = point[1], point[2]
  course = { x = x, y = y }
  local t, stuck, from = 0, 0, away(x, y)
  while true do
    wait(0.1)
    t = t + 0.1
    local far = away(x, y)
    if far and far <= 5 then
      release()
      return true
    end
    -- Once a second: a yard and a half nearer is progress.
    if far and math.floor(t) > math.floor(t - 0.1) then
      if from and from - far < 1.5 then
        stuck = stuck + 1
      else
        stuck = 0
      end
      from = far
      if stuck == 2 or stuck == 5 or (stuck == 0 and math.floor(t) % 9 == 4) then
        tap("Space")
      elseif stuck == 3 or stuck == 6 then
        tap(stuck == 3 and "Q" or "E", 0.9)
      end
    end
    if stuck >= 8 or t > 60 then
      local px, py = TrainPos()
      TrainLog(string.format("held up at %.1f %.1f on the way to %.1f %.1f", px or 0, py or 0, x, y))
      go(x, y, point[3] + 1, here)
      return false
    end
  end
end

-- The creature entry in a 3.3.5a GUID string, digits 7 to 12; 0 for a player's or none.
local function entryOf(guid)
  if not guid or string.sub(guid, 3, 5) ~= "F13" then
    return 0
  end
  return tonumber(string.sub(guid, 7, 12), 16) or 0
end

local function entry(unit)
  return entryOf(UnitGUID(unit))
end

local function logged(subevent, source, sourceName, dest, destName)
  local function seen(guid, name)
    if tally.units[guid] == nil then
      tally.units[guid] = true
      tally.fighters = tally.fighters + 1
    end
    if name then
      tally.names[name] = true
    end
  end
  if ours[entryOf(source)] then
    seen(source, sourceName)
    if string.sub(subevent, 1, 6) == "SPELL_" then
      tally.spells = tally.spells + 1
    end
  end
  local struck = entryOf(dest)
  if ours[struck] then
    seen(dest, destName)
    if subevent == "UNIT_DIED" and tally.units[dest] then
      tally.units[dest] = false
      tally.died = tally.died + 1
      if struck == KAZZAK then
        tally.kazzaks = tally.kazzaks + 1
      end
    end
  end
end

-- The lap, then the fountain, where a player stops: a look around and a window or two.
local function dalaran()
  go(START[1], START[2], START[3], 571)
  local began, walked = clock, 0
  for _, point in ipairs(LAP) do
    if walk(point) then
      walked = walked + 1
    end
  end
  local fountain = walk(FOUNTAIN)
  TrainLog(string.format("dalaran: %d of %d legs of the lap on foot, the fountain %s, %d s", walked,
    #LAP, fountain and "on foot" or "by a hop", clock - began))
  if walked < #LAP / 2 then
    error("the lap of Dalaran was not walked")
  end
  tap("D", 2.5)
  for _, window in ipairs({ "B", "M", "C" }) do
    tap(window)
    wait(1.5)
    tap(window)
    wait(0.5)
  end
  tap("A", 2.5)
end

local function summon(what, count)
  for _ = 1, count do
    gm(".npc add temp " .. what)
    wait(0.1)
  end
end

local function fight()
  local x, y, z, map = FIELD[1], FIELD[2], FIELD[3], FIELD[4]
  -- Our place: on the circle around the battle, facing its middle, from a new side each time.
  local places, way = 0, 1
  local function place()
    places = places + 1
    local a = places * 2.1
    go(x + ORBIT * math.cos(a), y + ORBIT * math.sin(a), z + 1, map, a + math.pi)
  end
  -- And from there around it, strafing.
  local function circle()
    place()
    course = { x = x, y = y, r = ORBIT, dir = way }
  end
  -- A new target, as the fight takes one: the next enemy, then the next friend. Answers whether
  -- it is a living summon of ours.
  local picks = 0
  local function pick()
    picks = picks + 1
    if picks % 2 == 0 then
      TargetNearestFriend()
    else
      TargetNearestEnemy()
    end
    return ours[entry("target")] and not UnitIsDead("target")
  end
  -- Kills every summon of ours on the field, which a temporary summon does not outlive: those
  -- the targeting finds from three sides of the circle, until two seconds pass without one, then
  -- those the combat log named, by name. Out of GM mode, in which nothing is an enemy to target.
  -- Answers how many it killed.
  local function sweep()
    local killed, t = 0, 0
    gm(".gm off")
    gm(".cheat god on")
    for _ = 1, 3 do
      place()
      local since = 0
      while since < 2 and t < 120 do
        if pick() then
          gm(".die")
          killed, since = killed + 1, 0
        end
        wait(0.06)
        since, t = since + 0.06, t + 0.06
      end
    end
    for name in pairs(tally.names) do
      local since = 0
      while since < 0.5 and t < 120 do
        TargetByName(name, true)
        if ours[entry("target")] and not UnitIsDead("target") then
          gm(".die")
          killed, since = killed + 1, 0
        end
        wait(0.15)
        since, t = since + 0.15, t + 0.15
      end
    end
    ClearTarget()
    -- A `.die` that lands after its target went kills us instead.
    wait(0.5)
    gm(".revive")
    gm(".gm on")
    wait(1)
    return killed
  end

  go(x, y, z, map)
  -- What a run that was killed left here is still fighting: the combat log names it in a moment.
  wait(3)
  local stale = sweep()
  if stale > 0 then
    TrainLog("fight: killed " .. stale .. " summons an earlier run left")
  end
  tally = { units = {}, names = {}, fighters = 0, spells = 0, died = 0, kazzaks = 0 }
  -- Summoned in GM mode, which nothing attacks: a ring of spots around the field's middle, one
  -- kind of guard and one leader on each, then Kazzak between them.
  for i, guard in ipairs(GUARDS) do
    local a = (i - 1) / #GUARDS * 2 * math.pi
    go(x + 14 * math.cos(a), y + 14 * math.sin(a), z + 1, map)
    summon(guard, PER_SPOT)
    summon(LEADERS[i], PER_LEADER)
  end
  local kazzaks = 0
  local function kazzak()
    kazzaks = kazzaks + 1
    gm(".gm on")
    go(x, y, z + 1, map)
    summon(KAZZAK, 1)
    circle()
    gm(".gm off")
  end
  kazzak()
  gm(".cheat god on")
  local summoned = #GUARDS * (PER_SPOT + PER_LEADER) + 1
  TrainLog("fight: " .. summoned .. " summoned")

  -- The fight as a player watches one: around it at a run, facing it, one way and then the other,
  -- a stop to look, a jump, a new target all the time and an instant of our own every other
  -- second. Each target that is a summon of ours with a victim throws a spell at it, or lays one
  -- on the middle, and Kazzak is summoned again when he dies.
  local began, n, thrown, mine, astray, hops = clock, 0, 0, 0, 0, 0
  while clock - began < FIGHT_SECS do
    n = n + 1
    if pick() then
      if n % 5 == 0 then
        thrown = thrown + 1
        local a = thrown * 2.4
        gm(string.format(".cast dest %d %.1f %.1f %.1f triggered", LAID[thrown % #LAID + 1],
          x + 8 * math.cos(a), y + 8 * math.sin(a), z + 1.5))
      elseif UnitExists("targettarget") then
        thrown = thrown + 1
        gm(".cast target " .. THROWN[thrown % #THROWN + 1] .. " triggered")
      end
      if n % 12 == 1 and UnitCanAttack("player", "target") then
        mine = mine + 1
        gm(".cast " .. SPELLS[mine % #SPELLS + 1])
      end
    end
    -- Twenty seconds each way, three of them standing.
    local beat = n % 266
    if beat == 0 then
      way = -way
      course.dir = way
    elseif beat == 113 then
      course.dir = 0
    elseif beat == 133 then
      course.dir = way
    end
    if n % 60 == 30 then
      hold("Space", true)
    elseif n % 60 == 31 then
      hold("Space", false)
    end
    -- Off the circle for five seconds is a fence or a wall in the way: back onto it.
    local far = away(x, y)
    astray = far and math.abs(far - ORBIT) > 12 and astray + 1 or 0
    if tally.kazzaks >= kazzaks then
      kazzak()
    elseif astray > 5 / CAST_EVERY then
      astray, hops = 0, hops + 1
      circle()
    end
    wait(CAST_EVERY)
  end
  release()
  TrainLog(string.format(
    "fight: %d casts asked of the summons and %d of us, %d Kazzaks, %d hops back to the circle; the combat log named %d summons, %d spell events of theirs, %d deaths",
    thrown, mine, kazzaks, hops, tally.fighters, tally.spells, tally.died))
  if tally.fighters < summoned / 2 or tally.spells < thrown then
    error("the fight was not the one asked for")
  end
  TrainLog("fight: killed " .. sweep() .. " summons left standing")
end

local session = coroutine.create(function()
  gm(".revive")
  gm(".gm on")
  gm(".cheat god on")
  wait(2)
  dalaran()
  fight()
  go(START[1], START[2], START[3], 571)
  wait(3)
end)

-- The session's end: every key let go, and the client quits, failed unless `ok`.
local function finish(self, ok, why)
  TrainLog(why)
  self:SetScript("OnUpdate", nil)
  release()
  TrainExit(ok)
end

-- A covered window or a locked screen draws about a frame a second, and a session played so is
-- no profile of play: two windows of STARVED_SECS in a row under STARVED_FPS end it.
local STARVED_SECS, STARVED_FPS = 15, 5
local frames, drawn, checkAt, starved = 0, 0, STARVED_SECS, 0

local wake = 0
local driver = CreateFrame("Frame")
driver:RegisterEvent("PLAYER_LEAVING_WORLD")
driver:RegisterEvent("PLAYER_ENTERING_WORLD")
driver:RegisterEvent("COMBAT_LOG_EVENT_UNFILTERED")
driver:SetScript("OnEvent", function(_, event, _, subevent, source, sourceName, _, dest, destName)
  if event == "COMBAT_LOG_EVENT_UNFILTERED" then
    logged(subevent, source, sourceName, dest, destName)
  elseif event == "PLAYER_LEAVING_WORLD" then
    leaving = leaving + 1
  else
    entered = entered + 1
  end
end)
driver:SetScript("OnUpdate", function(self, elapsed)
  clock = clock + elapsed
  frames, drawn = frames + 1, drawn + 1
  if clock >= checkAt then
    starved = drawn < STARVED_SECS * STARVED_FPS and starved + 1 or 0
    if starved == 2 then
      finish(self, false, string.format(
        "FAILED: %d frames in %d s, the window is covered or the screen locked", drawn, STARVED_SECS))
      return
    end
    drawn, checkAt = 0, clock + STARVED_SECS
  end
  if clock < wake then
    return
  end
  local ok, pause = coroutine.resume(session)
  if not ok then
    finish(self, false, "FAILED: " .. tostring(pause))
  elseif coroutine.status(session) == "dead" then
    finish(self, true, string.format("session done after %d s, %d frames a second", clock,
      frames / clock))
  else
    wake = clock + (pause or 0)
  end
end)
