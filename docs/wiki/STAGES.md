# Stages

Put a `stage.toml` beside the pack's `config.json`. No code is needed. Start
from [custom_stages/template](../../custom_stages/template/).

## stage.toml

```toml
place = "template_stage"          # lowercase folder name under stage/
display_name = "Template Stage"   # name on the stage select screen
id_name = "Template_Stage"        # the message and UI id; lowercased it must equal place
forms = ["normal", "omega", "battlefield"] # which forms exist
ships_battle_tree = false         # true only once stage/<place>/battle exists
normal_tree = "normal"            # "battle": the battle folder supplies every form
series = "mario"                  # series icon
disp_order = 121                  # position on the stage select screen
donor = "battlefield"             # the vanilla stage whose code and gimmicks run
hazards = false                   # optional: hazards always off (true: always on)
bgm = "smashbtl"                  # My Music playlist
bgm_setting_no = 0                # its column, 0 to 15
```

| Key | What it does |
|---|---|
| `donor` | Your stage runs this vanilla stage's code (moving parts, hazards) |
| `resource_place` | Your stage uses this vanilla stage's whole file tree |
| `hazards` | `false` turns the donor's hazards off whatever the Stage Hazards rule says, `true` keeps them on. Left out, the rule decides |

`content_donor`, `content_donor_tree` and `carry_donor_scenery` are Clone
Pack Workbench keys, ignored by the engine. Always set `content_donor_tree`
with `content_donor`.

A stage with `donor` also answers as its donor wherever the game or a fighter
tests for one particular stage (a camera, an item rule, a Final Smash on
Mishima Dojo), when it picks the items, Assist Trophies and Poké Ball Pokémon
the donor leaves out, and when the match draws its random setup (Minecraft
World, Super Mario Maker). Everything else still sees your stage's own id: its
files, name and records. `stage_donor_tests = false` in
`sd:/ultimate/dionysus/settings.toml` turns this off.

stage_config's `gimmick_param` cannot name a cloned stage, so it never reaches
yours: use `hazards`.

## Items

Each stage leaves out some items, Assist Trophies and Poké Ball Pokémon: King
of Fighters Stadium leaves out 43, Final Destination only Nikki. Yours starts
from its donor's list, and three keys change it:

```toml
items_start = "donor"          # "donor" (the default) or "all": nothing left out
items_off = ["moon", "heart"]  # also left out
items_on = ["mushroom"]        # let back in
```

Names are the game's: `heart`, `moon`, `kasey` (Abra), `kabigon` (Snorlax). A
name in both lists stays out. A list may run over several lines, but an older
Dionysus refuses the whole `stage.toml` over that, so the Workbench writes one. The
Workbench's Pick items button shows every one by its English name. A stage
without `donor` starts from all. The players' item switch still applies on
top. `stage_donor_tests = false` drops the donor's list but not these keys.

A prcxml made for `item/common/param/item_switch_param.prc` works from
`stage/<place>/normal/param/item_switch_param.prcxml` (`battle/param/` with
`normal_tree = "battle"`). Dionysus reads the
`table` of its first `itsw_normal` row, whatever its index or `name`: each
entry switches the item at that position off (0) or on. It applies after
`items_start` and before `items_off` and `items_on`.

## Stage parameters

A donor's code reads its `.stdat` files by file name. Keep the donor's names
in your own folder: a Suzaku Castle clone ships
`stage/<place>/normal/param/sf_suzaku.stdat`, never `<place>.stdat`. A renamed
file loads but is never read, and the stage runs on built-in values. The
Workbench linter lists the names each donor reads.

Star KOs and Screen KOs follow `can_futtobi_back` and `can_futtobi_front` in
your `stageparam_<place>.stprm`, not your donor. Copy the donor's file to keep
its rules, or set the two flags yourself. Stages that travel (Wuhu Island, Delfino Plaza, Skyloft) switch numbered
`.stprm` files per section: keep the donor's set.

To change a few values of a borrowed `.stprm` or `.stdat`, put a
`stageparam_<place>.stprmxml` or `<donor>.stdatxml` next to it: Dionysus
patches the donor's file for your stage only
([PARAMETERS.md](PARAMETERS.md#patches-for-borrowed-files)).

Reverb, the sound settings and the box CPUs weigh come from your
donor's rows in `param/sound/stage_sound_settings.prc` and
`fighter/common/ai/param/stage_param.prc`. Without `donor` (or with
`stage_donor_tests = false`) a stage has no reverb, scale 1, offset 0 and no
box. To set your own, ship a prcxml made for those files in
`stage/<place>/normal/param/`:

| File | Read from its first row |
|---|---|
| `stage_sound_settings.prcxml` | `info_`: `reverb_type_`, `scale_`, `offset_` |
| `stage_param.prcxml` | `area`: `x0`, `y0`, `x1`, `y1` (all four) |

The row index, `place_id_` and `stage_name` do not matter. `reverb_type_` is
one of 11 presets: 0 none, 1 outdoors, 2 to 4 small, medium and large rooms,
10 Hanenbow's delay. A sound field you leave out keeps the donor's value.

A plugin can set the same rows by `place`, with the files' field names:
`stage::sound(place, "reverb_type_").int(2)`,
`stage::cpu_area(place, "x0").set(-80.0)`; and the item keys with
`set_items_start` and `set_item` ([API](../API.md#stages)).

Keys of your own go in `stage/<place>/normal/param/param.prcxml`; a plugin
reads them for the stage being played with `stage::param_float("key")`
([Params of your own](PARAMETERS.md#params-of-your-own)).

Stage-select icons (`stage_<N>_<id_name>.bntx`, `id_name` lowercased) go
under `ui/replace/stage/stage_<N>/` or, as the patch-era stages' do,
`ui/replace_patch/stage/stage_<N>/`. A stage reads one tree (`is_patch` in its
row): the engine points yours at the tree that has your icons, so keep them in
one.

## Past 121 stages

The game has 121 stage buttons. Dionysus adds more, up to 255, for any stage
on the screen, whichever mod added it. Players pick how with `stage_select_ui`
in `settings.toml` (see the README).

`disp_order` sets where a stage sits; stages sharing a value sit side by side.
In `stage.toml` it goes up to 255. In the CSK Collection's database JSON it stops at 127:
above that, the whole file is refused and every row in it is lost.
To place a row higher, keep the JSON at 127 or lower
and put a `stage_order.toml` in the pack's folder:

```toml
ui_stage_my_stage = 130   # its ui_stage_id = its position, 0 to 255
```

A plugin can do the same with `stage::set_disp_order("ui_stage_my_stage", 130)`.

## Several stages in one pack

```toml
[[stage]]
place = "sector_z"
id_name = "Sector_Z"
donor = "fox_corneria"

[[stage]]
place = "badtime"
id_name = "Badtime"
donor = "pictochat2"
```

Each stage keeps its own `stage/<place>` folder and sound files, and the
pack's one `config.json` lists all of them. Engines up to `0.2.1-beta.1` read
only the single-stage form and load nothing from a file with blocks.

## Music

```toml
bgm = "demon"           # a playlist, by series name or full label ("bgmdemon" is the same)
bgm_setting_no = 0      # which column of the playlist starts, 0 to 15
bgm_selector = false    # true adds the album selector
```

Most playlists only fill column 0; the boot log warns when the column is
empty. Left out, the stage uses its `donor`'s playlist; with no `donor`
either, My Music is empty.

For a track list of your own, publish a playlist with `playlist_entries` in
the CSK Collection's JSON under `sd:/ultimate/mods/<pack>/database/` and point
`bgm` at it. Do not put `stage_database_entries` in that JSON; the engine
writes the stage row itself.

## Behind another stage's icon

```toml
secret_of = "battlefield"   # pick this stage while holding the command to play yours
secret_command = "l"        # l (default), r or l_r
disp_order = -1             # optional: no icon of its own
```

Like Boxing Ring's Punch-Out!! version. `secret_of` is a stage's place
(`battlefield`, `punchoutsb`) or its `ui_stage_` id, another clone's
included. The engine changes only that stage's secret.

- The button is read on the frame A picks the stage. A stage select that
  turns pages with L and R (Ultimate S) turns the page when L or R comes
  first: press it on the same frame as A.
- Boxing Ring (`punchoutsb`) and Minecraft World (`pickel_world`) have a
  secret of their own; yours replaces it and the boot log says so.
- The form picked on the base carries over, so ship the forms it offers.

## Forms

With `ships_battle_tree = false`, the normal folder supplies every form. Set
it true only once `stage/<place>/battle` exists. A missing folder crashes the
load; it does not fall back.

A stage made only as a battle form (like a Battlefield-form replacement) sets
`normal_tree = "battle"`: the battle folder then supplies every form, Normal
included, and no normal folder is needed. It implies `ships_battle_tree =
true`. Pick a `donor` without Normal-form gimmicks, such as `battlefield`:
the Normal form runs the donor's Normal-form code, and reads the donor's
Normal-form `.stdat` from `battle/param/` under its own name.

Each form can have its own collision, settings, models, camera, effects and
sounds, so test every form you enable.

## Moving platforms

A moving platform needs its collision in the `.lvd` file plus a matching
dynamic collision entry. The engine applies that entry only while your stage
is running, so other stages with the same `donor` are unaffected. Use the
exact collision and bone names from your own stage files.

Without `config_stage.toml`, list the model sets in `stage.toml`:

```toml
dynamic_collisions = ["platform_set"]
```

For each collision that follows a bone:

- subname: the model set's name, exactly
- bone name: the bone it follows
- points: in that bone's space

The set needs a motion that moves the bone,
`stage/<place>/normal/motion/<set>/<set>_00.nuanmb`; it plays by itself.
Bind a set here or in `config_stage.toml`, not both.

## Model set motions

A model set's motion (`motion/<set>/<set>_00.nuanmb`) plays from the start
of the battle and loops. List the sets that should wait instead:

```toml
paused_motions = ["gdor_01_set", "gmov_00_set"]
```

They hold their first frame until a plugin starts them:

```rust
use dionysus_api::stage;

stage::set_motion_frame("gdor_01_set", 0.0)?;
stage::set_motion_rate("gdor_01_set", 1.0)?;   // 0 holds it, 0.5 half speed
let now = stage::motion("gdor_01_set")?;        // frame and rate
```

These act on the stage being played. A collision bound to the set (see
Moving platforms) follows its motion. A set without a skeletal motion has
nothing to control (`Engine(-2)`).

## Ladders

```toml
[[ladder]]        # [[stage.ladder]] inside a [[stage]] block
x = 625           # the foot of the ladder
y = -50
height = 80
width = 10        # optional, 10 by default
```

Each table builds Ultimate's own ladder (the one 75m uses) on the stage's
normal form: fighters catch it, climb up and down, and step off the top with
their ladder animations. It draws nothing, so the ladder belongs in your stage
model. Ladder tables go after the stage's own keys; up to 64 per stage.

## Barrel cannons

```toml
[[barrel]]               # [[stage.barrel]] inside a [[stage]] block
x = 1165                 # centre
y = 190
model = "gbc_00_set"     # optional: a model set of this stage, drawn and turned with the barrel
rotation = 0             # degrees, counter-clockwise from facing right
rotation_max = 90        # the other end of the sweep (default: rotation)
rotation_speed = 1.08    # degrees per frame; 0 keeps it still
always_rotate = true     # turn even when empty (otherwise only while loaded)
full_rotate = false      # spin all the way round instead of sweeping
auto_fire = false        # fire by itself at fire_rotation (otherwise on the attack button)
fire_rotation = 0
fire_delay = 0           # frames between the fire and the shot
speed = 5                # shot: speed, decrease per frame, gravity, speed at which it ends
decrease = 0.075
gravity = 0.025
fall_speed = 0.25
width = 20               # entry area
height = 15
path = [990, 55, 990.75, 56.4]   # optional: x, y per frame; the shot follows it
path_speed = 2.5                 # path frames per game frame
```

Each table builds Ultimate's own barrel cannon (the one Kongo Jungle uses) on
the stage's normal form, with the turning and firing rules of Brawl's barrels.
Fighters drop in, wait, and are shot along the barrel's direction, or along
`path` when it is given. A barrel draws nothing unless `model` names one of
the stage's model sets (one set per barrel, since a set is drawn once); the
model faces up at rest. Up to 64 per stage.

## Springs

```toml
[[spring]]               # [[stage.spring]] inside a [[stage]] block
x = 155                  # where the spring stands
y = -30
model = "gspr_00_set"    # optional: a model set of this stage, drawn and tilted with the spring
rotation = 0             # degrees; negative leans right, positive leans left
speed = 4                # launch speed (default 4)
width = 10               # contact area, centred on x + offset_x, y + offset_y
height = 8
offset_x = 0
offset_y = -2
launch_frame = 3         # with model: the motion frame the launch comes at
joint = "SpringTop"      # with model: the joint the fighter is held on until then
```

Each table builds Ultimate's own spring (the one Windy Hill uses) on the
stage's normal form. A fighter that lands on it is launched at `speed` along
the spring's lean, and bounces again each time it lands back on it. A speed
of 4 lifts Mario about 95 units. A spring draws nothing unless `model` names
one of the stage's model sets (one set per spring). With `launch_frame`, a
landing plays the set's motion (`motion/<set>/<set>_00.nuanmb`), holds the
fighter on `joint` and launches at that frame; without it the launch is
immediate. Up to 64 per stage.

## Doors

```toml
[[door]]                 # [[stage.door]] inside a [[stage]] block
x = 1770                 # where the fighter walks to
y = 75
width = 15               # entry area, centred on x + offset_x, y + offset_y
height = 20
offset_x = 0
offset_y = 10
air = false              # true: an air door, entered while airborne
player = 1               # optional: only this player (1 to 8) may enter
```

A fighter standing (or, for an air door, flying) in the area with the stick
held up enters `FIGHTER_STATUS_KIND_GIMMICK_DOOR`, the status Brawl's
Subspace doors used: it walks to `x`, turns and walks into the door (an air
door draws it to `x`, `y` and fades it). Only statuses that allow it (wait,
walk, run and the like) can enter, and a Nana-style partner cannot.

A door ends nothing by itself: the fighter stays in the door status until a
plugin acts, for example by starting the next battle. A door draws nothing;
it belongs in the stage model. Up to 64 per stage.
