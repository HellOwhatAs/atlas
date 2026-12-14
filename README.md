# World Atlas

World Atlas adds a minimap, a full-screen map and waypoints to Horizon. Its surface map also reads the distant terrain your client has already loaded through Horizon’s **level of detail (LOD)** system. You can follow a coastline or find a river crossing beyond the area you have walked. As finer terrain arrives, the same map fills in more detail.

This fork builds on [publicusr’s World Atlas](https://github.com/publicusr/atlas). The client-side WebAssembly package runs on [Horizon](https://github.com/horizon-rust/horizon).

![Waypoint beams with icon labels, the compass bar and the minimap over a taiga village](docs/img/01-hero.png)

## How the surface preview works

- **Look ahead.** Atlas fills gaps in the surface survey from resident chunk columns and ready Horizon LOD tiles. Areas without either source stay blank.
- **Spot snowfields.** Thin snow can disappear from LOD geometry. Atlas reads surviving snow indicators and estimates cover over grass in snowy land biomes until detailed chunks arrive.
- **Zoom in.** Atlas revisits visible chunks in outward square rings. When Horizon supplies finer tiles, Atlas refines the preview, down to one- or two-block samples where available. A fully surveyed chunk takes priority over the preview.
- **Clear cached previews.** In **Options > Mods > World Atlas > Config**, choose **LOD previews** and confirm to clear the ordinary and fine LOD caches across all worlds and dimensions. Explored maps and waypoints are kept.
- **Return later.** Preview samples are saved per world and dimension. Panning away, closing the map or reconnecting can reuse them. Cave maps and the **PNG** export use the explored survey.

## Features

- **Minimap**: square or round, north-up or rotating, any corner, adjustable size and zoom.
- **World map** (M): everything you explored, in biome colours. Smooth drag and zoom; the cursor
  shows coordinates, biome and the matching Nether / Overworld position.
- **Layers**: surface, the caves at your height, and the Nether below and above its roof.
- **Radar**: mobs as their faces, plus players and dropped items. Hover one on the map for its name.
- **Waypoints** (J): name, colour, an **icon** (a shape, any item or any mob face), exact X Y Z,
  hide, track, beams in the world. J puts the waypoint on the block you aim at. Per-waypoint
  **beam switch**, beams that fade when you're close, a search box, **temporary waypoints** that
  delete themselves when you arrive (Shift+J, or click a structure on the map), the last 3 deaths,
  automatic Spawn / Bed, linked Nether waypoints, sharing through chat and `/atlas add`.
- **HUD**: quick zoom (`[` / `]`), hold **Z** to enlarge the minimap, an optional **compass bar**
  with your waypoints; the minimap gives way to F3, chat and menus.
- **Explore**: chunk grid, slime chunks and structures. Exact in single player and on a LAN host;
  on other servers, possible positions from a seed you enter.
- **Export** the map as a PNG.

### Waypoints and HUD

<table>
  <tr>
    <td width="50%"><img src="docs/img/09-map-list.png" alt="World map with the waypoint list: search, beam switches, icons"></td>
    <td width="50%"><img src="docs/img/10-icon-picker.png" alt="Waypoint popup with X Y Z and the icon picker searching ender"></td>
  </tr>
  <tr>
    <td>Waypoint list: search, beam switches, icons</td>
    <td>X Y Z, beam, temporary, and the icon picker</td>
  </tr>
  <tr>
    <td><img src="docs/img/11-temporary.png" alt="Clicking a structure opens a temporary waypoint"></td>
    <td><img src="docs/img/12-enlarged.png" alt="Minimap enlarged while Z is held"></td>
  </tr>
  <tr>
    <td>Click a structure: a temporary waypoint there</td>
    <td>Hold Z: bigger minimap</td>
  </tr>
</table>

### Maps and overlays

<table>
  <tr>
    <td width="50%"><img src="docs/img/02-world-map.png" alt="World map with waypoints and biome colours"></td>
    <td width="50%"><img src="docs/img/03-radar.png" alt="Mob faces on the world map, one named on hover"></td>
  </tr>
  <tr>
    <td>World map</td>
    <td>Radar</td>
  </tr>
  <tr>
    <td><img src="docs/img/04-caves.png" alt="Cave layer of a cave system"></td>
    <td><img src="docs/img/05-nether.png" alt="Nether map under the roof"></td>
  </tr>
  <tr>
    <td>Cave layer</td>
    <td>Nether</td>
  </tr>
  <tr>
    <td><img src="docs/img/06-structures.png" alt="Structure markers and the filter panel"></td>
    <td><img src="docs/img/07-waypoint.png" alt="New waypoint bubble pointing at a block"></td>
  </tr>
  <tr>
    <td>Structures and filter</td>
    <td>J: waypoint on the aimed block</td>
  </tr>
  <tr>
    <td><img src="docs/img/08-round-minimap.png" alt="Round minimap that turns with the player"></td>
    <td></td>
  </tr>
  <tr>
    <td>Round, rotating minimap</td>
    <td></td>
  </tr>
</table>

## Install

**World Atlas 0.5.2 targets Horizon Nightly 2026-12-13 (`7ec3f5b`).** This build removes the clipboard imports that prevented 0.5.1 from loading on this Nightly. The same WebAssembly package is used on all client platforms.

1. Download [world_atlas-0.5.2-horizon-7ec3f5b.hmod](https://github.com/HellOwhatAs/atlas/releases/download/v0.5.2/world_atlas-0.5.2-horizon-7ec3f5b.hmod) from the [0.5.2 release](https://github.com/HellOwhatAs/atlas/releases/tag/v0.5.2).
2. Open your game folder (launcher → your instance's ⋮ → Open folder) and put the file in the
   `horizon-mods/` folder there. **A new install doesn't have that folder yet: create it yourself**
   (named exactly `horizon-mods`). Don't use `horizon-native-mods/`: World Atlas isn't a native mod, and the
   launcher refuses it there with "not a native package".
3. Add the line `mod.world_atlas:true` to `horizon-mods.txt` in the same game folder, next to `options.txt`
   (create the file if it isn't there).
4. Restart the game.

To upgrade from World Atlas 0.4.1 or later, close the game and replace the old `.hmod`. Keep only one World Atlas package in `horizon-mods/`. Your maps, waypoints, LOD previews and settings carry over.

To start over, open **Options → Mods → World Atlas → Config**. Choose **World Atlas data → Reset...**, then **Confirm deletion**. This clears Atlas maps, waypoints, saved seeds and exports for all local worlds and servers and restores Atlas settings and key bindings.

**Coming from Atlas 0.4.0 or older** (id `atlas`): since 0.4.1 it's called World Atlas (`world_atlas`),
because the registry's id `atlas` belongs to another author's earlier mod. A mod can only reach its own
folders, so copy your data over once, with the game closed: `horizon-mod-data/atlas/` to
`horizon-mod-data/world_atlas/` and `horizon-mods/.horizon-mod-data/atlas/` to
`horizon-mods/.horizon-mod-data/world_atlas/`. Then remove the old `.hmod` and change `mod.atlas:true` to
`mod.world_atlas:true`. Rebound keys go back to their defaults once; `/atlas` keeps its name.

Coming from 0.3.x: your map and waypoints
carry over; don't go back to 0.3.x afterwards (it can't read the new icon and flags).

## Keys

Rebindable in Options > Controls.

| Key | Does |
|---|---|
| **N** | Minimap on / off |
| **M** | World map |
| **J** | New waypoint on the block you aim at (else where you stand) |
| **Shift+J** | The same, temporary (deleted when you get there) |
| **[** / **]** | Minimap zoom in / out |
| **Z** (hold) | Bigger minimap |

| On the world map | Does |
|---|---|
| Drag / wheel | Move / zoom |
| Right-click | New waypoint |
| Click a marker | Edit it |
| Space | Back to you |
| Esc or M | Close |

In the waypoint bubble: Enter saves, Esc cancels, Tab moves between the name and X / Y / Z, Delete
deletes. Chat: `/atlas add <name> <x> <y> <z> [dimension]` (`~` = where you are).

Settings, files and known limits: [`atlas/README.md`](atlas/README.md).

## Layout

- `atlas/`: mod source, manifest, assets and [build instructions](atlas/README.md#building-and-testing).
- `atlas/src/atlas-explore/`: a dependency-free library (Java `Random`, slime chunks, structure placement,
  strongholds) used by the Explore layer. `cargo test` inside it.

## Licence

MIT, see [`LICENSE`](LICENSE). By publicusr.
