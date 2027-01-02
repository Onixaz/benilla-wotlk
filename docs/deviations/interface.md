# Interface

The stock interface, its Lua functions, text, and what the interface draws.

## The stock interface's files

| What | 12340 | benilla |
|---|---|---|
| Bags at a vendor or mailbox (`crates/benilla-app/assets/ui/ContainerFrameAdapters.xml`) | `OpenBackpack` opens the backpack alone | opens every equipped bag, and `CloseBackpack` leaves open the ones that were |
| The durability figure (`crates/benilla-app/assets/ui/FrameXMLFixes.xml`) | places the frame only as it shows or hides, so a side piece that appears later hangs off the screen edge | places it again after each of its events |
| The Effects options (`crates/benilla-app/assets/ui/FrameXMLFixes.xml`) | two settings ask for a restart and two for a logout | all apply on Okay, so none asks |
| A channel notice with no text (`crates/benilla-app/assets/ui/FrameXMLFixes.xml`) | the stock handler raises an error, as on `NOT_IN_LFG` | drops the notice |
| The pet spell book's autocast border (`crates/benilla-app/assets/ui/SpellBookAdapters.xml`) | 60 on a 37 button | 71.53, the pet bar's proportion |
| A resized window (`crates/benilla-app/src/ui_host/script/manifest.rs`) | reloads the interface on a new aspect (`0x51fb80`) | keeps it loaded and sizes the full-screen quads again |
| A changed interface file (`crates/benilla-app/src/ui_host/script/manifest.rs`) | checks the signature of `FrameXML.toc` and the glue's, and quits when it fails | checks no signature and loads the file |
| A `<Script file=>` with a folder in it (`crates/benilla-ui/src/loader/mod.rs`) | reads it from the install folder | reads it from the folder of the file that names it |
| Line numbers in script errors (`crates/benilla-ui/src/loader/mod.rs`) | count from the script body's first line | count from the file's first line |
| A `<TexCoords>` (`crates/benilla-ui/src/loader/regions.rs`) | also takes a `<Rect>` child and fills in a missing edge | takes only the four edges, all given |
| A saved-variables file that fails to load (`crates/benilla-ui/src/script/saved.rs`) | is written over with the defaults at logout | is left alone, and the player is told |
| Saved tables inside tables (`crates/benilla-ui/src/script/saved.rs`) | have no depth limit | stop at 32 deep and write `nil` past it |
| An addon's `Bindings.xml` with no header (`crates/benilla-ui/src/script/keybind.rs`) | files its rows under the last header of the file before it | opens a header of the addon's name |
| Enabling an addon that does not exist (`crates/benilla-ui/src/script/addon.rs`) | keeps an entry for the name | does nothing |

## Lua functions and widgets

| What | 12340 | benilla |
|---|---|---|
| `date`, `time` of a date table, calendar times and screenshot names (`crates/benilla-ui/src/civil.rs`) | use the computer's local time | use UTC |
| `OnSizeChanged` (`crates/benilla-ui/src/script/object/layout_methods.rs`) | fires as the layout is applied, inside the call that asked for it | fires at the next layout pass |
| `OnHide` during a `SetParent` (`crates/benilla-ui/src/widget/propagation.rs`) | runs with the frame already out of the old parent's children | runs with it still in them |
| `RegisterAllEvents` (`crates/benilla-ui/src/script/model.rs`) | joins each event's list, in order of time, and `UnregisterEvent` can take one out | is called after the event's own list, and only `UnregisterAllEvents` ends it |
| `ClearAllPoints`, then a resize (`crates/benilla-ui/src/script/layout.rs`) | drops the frame's last place (`0x489570`) | keeps it |
| Two textures in one layer (`crates/benilla-ui/src/order.rs`) | are drawn in the order of their texture handles | are drawn in the order they were made |
| A region's methods (`crates/benilla-ui/src/script/object/events_regions.rs`) | are the region's own | include the texture methods, which do nothing on it |
| `SetModel` with a file that is not there (`crates/benilla-ui/src/script/modelframe.rs`) | raises `Invalid model file` | stores the name, as the file loads later |
| `SetFont` with a file that is not there (`crates/benilla-ui/src/script/font.rs`) | answers nil | answers 1, and a fallback font draws |
| `SetJustifyH` on a message frame (`crates/benilla-ui/src/widget/kinds/messageframe.rs`) | sets its font's, which the font's own getter then reads | is kept on the frame alone |
| Dragging a slider's thumb (`crates/benilla-ui/src/widget/kinds/mod.rs`) | centres the thumb on the cursor | holds the point that was grabbed |
| A `SimpleHTML` block with no width (`crates/benilla-ui/src/script/simplehtml/mod.rs`) | has width 0 | takes its text's width |
| A handler that is no function (`crates/benilla-ui/src/loader/scripts.rs`) | is kept until a call fails | is logged and cleared |
| Infinity in `string.format` (`crates/benilla-ui/src/script/formatted_text.rs`) | also takes the precision, as `1.#INF00` | prints bare, as `1.#INF` |
| An unknown CVar in game (`crates/benilla-ui/src/script/cvars.rs`) | raises `Couldn't find CVar named` in `GetCVarDefault` (`0x5101b0`) and `SetCVar` (`0x514d24`) | warns once and goes on |
| `set` with an unknown CVar on the console (`crates/benilla-app/src/runtime/console.rs`) | makes a new CVar | refuses it |
| A modified click bound to one side (`LSHIFT`) (`crates/benilla-ui/src/script/modified_click.rs`) | needs that side's key | takes either, and reads the side back |
| Chat window colours past 0 to 1 (`crates/benilla-ui/src/script/chat_window.rs`) | keep the low byte (`0x4fc470`, `0x4fc5b0`) | are held to 0 and 1 |
| `BuyTrainerService(0)` (`crates/benilla-ui/src/script/trainer/mod.rs`) | buys every service shown (`0x594e50`) | does nothing |
| `TargetUnit` by a name several units have (`crates/benilla-ui/src/script/unit/bindings.rs`) | takes the first its walk meets, and says so when none has it | takes the nearest, and says nothing |
| `UnitCanCooperate` (`crates/benilla-ui/src/script/unit/bindings.rs`) | asks both factions' templates | answers 1 for any friendly player |
| A party member's pet in the stat modifiers (`crates/benilla-ui/src/script/char_sheet.rs`) | is answered (`0x6127f0`, `0x612900`) | reads 0 |
| A creature of type "Not specified" (`crates/benilla-app/src/frames/unit.rs`) | is named | has no type, so the tooltip's level line leaves it out |
| The highest-rank filter of the spell book (`crates/benilla-ui/src/script/spellbook.rs`) | compares a tab's last spell with the next tab's first, which can hide it | compares within one tab |
| `SetLFGComment` (`crates/benilla-ui/src/script/lfg/api.rs`) | cleans the text, then cuts it at 64 (`0x5539a0`) | only cuts it |

## Chat and edit boxes

| What | 12340 | benilla |
|---|---|---|
| Up and Down through old lines (`crates/benilla-ui/src/widget/kinds/editbox.rs`) | go round a ring and lose the line being typed | stop at each end and bring that line back, as a shell does |
| Left and Right with text selected (`crates/benilla-ui/src/widget/kinds/editbox.rs`) | drop the selection and step once from the caret | go to that end of the selection |
| Down onto a short last line (`crates/benilla-ui/src/widget/kinds/editbox.rs`) | stops before its last letter | reaches its end |
| Selecting by dragging (`crates/benilla-ui/src/widget/kinds/editbox.rs`) | extends by each mouse move, so a fast turn keeps the far end | selects from where the drag began |

## Text and names

| What | 12340 | benilla |
|---|---|---|
| Big interface text (`crates/benilla-ui/src/text/mod.rs`) | is drawn at 32 pixels at most and stretched | is drawn at its real size |
| Glyph edges (`crates/benilla-app/src/ui_host/text/mod.rs`) | are hinted (load flags `0x208a`, `0x20c2`) | are not, so stems are a little thinner at small sizes |
| Kerning (`crates/benilla-app/src/ui_host/text/layout/mod.rs`) | moves a pair closer, almost always by 0 pixels | is left out |
| The row text stands on (`crates/benilla-app/src/ui_host/text/layout/mod.rs`) | as the font gives it | one pixel lower |
| The width of a text (`crates/benilla-app/src/ui_host/text/layout/measure.rs`) | as measured | one pixel more |
| Names over heads and raid marks (`crates/benilla-app/src/units/nameplates.rs`) | write depth | do not, and overlapping ones are sorted |
| Combat text (`crates/benilla-app/src/units/combat_text/mod.rs`) | stretches letters of 32 pixels at most | draws each size sharp |

## Nameplates and chat bubbles

| What | 12340 | benilla |
|---|---|---|
| Their size on a big screen (`crates/benilla-app/src/units/vplates.rs`) | grows with the screen's diagonal without limit | grows slower past the size of the border's art |
| The lit plate (`crates/benilla-app/src/units/vplates.rs`) | adds a glow round it | brightens its bar. The glow region still shows, as addons ask for it |
| Plates of units that are not the target (`crates/benilla-app/src/units/vplates.rs`) | are drawn at half alpha (`0x7F`) | are dimmed less |
| The level number and the name's shadow (`crates/benilla-app/src/units/vplates.rs`) | 0.009 tall, and a shadow of 0.001 of the screen | 0.0086 tall, and a shadow of one pixel |
| Plate and bubble borders (`crates/benilla-app/src/units/vplates/border.rs`) | are stretched and stand between pixels | are resampled sharp and stand on whole pixels |
| A mounted unit's name (`crates/benilla-app/src/units/nameplates.rs`) | rides its seat's whole swing | rides a part of it |
| A plate that fades out (`crates/benilla-ui/src/script/nameplate.rs`) | multiplies its alpha by the time left every frame (`0x98ebfb`), so the speed depends on the frame rate | fades evenly over the same second |

## Portraits, panes and icons

| What | 12340 | benilla |
|---|---|---|
| Round portraits (`crates/benilla-app/src/ui_host/portrait/mod.rs`) | are drawn at 64 by 64 | are drawn at 256 by 256 |
| The portrait of a pet out of view (`crates/benilla-app/src/frames/portraits.rs`) | keeps its face, from a cache | shows the stand-in. Only the four party slots keep a face |
| The auction house's dressing room (`crates/benilla-app/src/ui_host/portrait/mod.rs`) | has a model of its own | shares the dressing room's |
| A model pane with a body in it (`crates/benilla-app/src/ui_host/portrait/mod.rs`) | draws the model alone | has a near-black ground |
| The bright edge of a cooldown (`crates/benilla-app/src/ui_host/script/extract/cooldown.rs`) | is drawn unblended (`0x5ebdf3`) | is blended, so only the line shows |
| An item, quest or objective still unknown (`crates/benilla-app/src/frames/quest_log.rs`) | reads as a blank | reads `...` |
| Minimap blips (`crates/benilla-app/src/frames/minimap/blips/mod.rs`) | move about once a second (`0x581e80`) | move every frame |
| An unknown cast failure (`crates/benilla-ui/src/frames/action/cast_fail.rs`) | shows nothing | shows its number |
| A cast failure with nothing to fill in (`crates/benilla-ui/src/frames/action/cast_fail.rs`) | shows the bare `%s` | leaves the `%s` out |
| An error line with no text (`crates/benilla-app/src/frames/action/errors.rs`) | shows an empty line | shows nothing |

## Model widgets

- **12340:** A `<Model>` widget draws its model in the UI pass at its pane's rect, with no cap on
  how many panes draw at once (`0x960240` queues `0x95fc30` for each).
- **benilla:** at most 32 panes draw at once (`UI_MODEL_FRAMES` in
  `crates/benilla-app/src/ui_host/portrait/mod.rs`); a pane past the pool draws nothing. Each pane's model
  frame camera is spawned up front on a render layer of its own, so the pool is fixed.

## The login screens

| What | 12340 | benilla |
|---|---|---|
| The profanity and reserved-name lists (`crates/benilla-ui/src/script/glue_create.rs`) | are checked as a character is made | are left to the server |
| A declined name's forms (`crates/benilla-ui/src/script/glue_select.rs`) | are checked against the name (`0x6b0fc0`) | are left to the server |
| A refused rename (`crates/benilla-app/src/glue/glue_mgr.rs`) | hands the screen the text, which its handler cannot look up | hands it the key |
| A reply to another question (`crates/benilla-app/src/glue/glue_mgr.rs`) | ends whatever the screen waits for | ends only its own |
