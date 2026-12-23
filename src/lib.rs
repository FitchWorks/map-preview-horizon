//! Map Preview on Horizon's mod API: a Part on the filled map item draws its
//! picture in the tooltip and in the slot. The maps' pictures and colours and
//! the textures the slot's frame is cut from are all read through the API, so
//! the mod patches nothing in the game.
use mod_api::{
    self, ClientHost, ClientTickPostEvent, Hooks, Identifier, ItemDecorationsEvent, ItemPart,
    ItemStack, PackType, Registrar, RegistrationContext, SettingChangedEvent, SettingSpec, Tag, Text,
    TextureAtlas, TextureAtlasStitchedEvent, TooltipComponentDrawEvent, TooltipComponentEvent,
};

mod png;
/// The mod's logic.
pub mod preview;

use preview::{self as m, OPTS, Settings};

/// The settings as the page keeps them.
fn read(host: &dyn ClientHost) -> Settings {
    Settings::from_choices(|key| host.setting_choice(key))
}

/// An integer component of `stack` (`minecraft:map_id`).
fn int_component(stack: &ItemStack, id: &str) -> Option<i32> {
    let patch = stack.components()?.as_nbt();
    patch.iter().find_map(|(key, value)| match value {
        Tag::Int(v) if key.to_string_lossy() == id => Some(*v),
        _ => None,
    })
}

/// The map a stack shows.
fn map_id(stack: &ItemStack) -> Option<i32> {
    int_component(stack, "minecraft:map_id")
}

/// A map locked in a cartography table, the client may not know it yet: the
/// stack still carries the lock it is getting (`map_post_processing` 0).
fn locking(stack: &ItemStack) -> bool {
    int_component(stack, "minecraft:map_post_processing") == Some(0)
}

/// Map `id`'s picture as the client has it now.
fn picture(host: &dyn ClientHost, id: i32) -> Option<m::MapPicture> {
    host.map_data(id).map(|map| m::MapPicture { colors: map.colors, locked: map.locked })
}

/// Map `id` is being drawn: each tick keeps its picture up to date from now
/// on, and one not kept yet is read at once.
fn want(host: &dyn ClientHost, id: i32) {
    m::want(id);
    if m::with_map(id, |_, _| ()).is_none()
        && let Some(map) = picture(host, id)
    {
        m::set_maps(|| host.map_palette(), vec![(id, Some(map))]);
    }
}

/// Texture `name` as the player's resource packs have it.
fn texture(host: &dyn ClientHost, name: &str) -> Option<m::Sprite> {
    let id = Identifier::parse(&format!("minecraft:textures/{name}.png")).ok()?;
    m::first_frame(png::decode(&host.resource(PackType::ClientResources, &id)?)?)
}

/// The map background behind a tooltip's picture.
const CHECKER: &str = "map/map_background_checkerboard";

#[derive(Default)]
struct MapPreview;

#[mod_api::horizon_mod]
impl Hooks for MapPreview {
    /// The settings page (one choice per option) and the map item's Part.
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let defaults = Settings::default();
        for (i, opt) in OPTS.iter().enumerate() {
            let options = opt.choices.iter().map(|(v, _)| m::choice_key(opt.key, *v));
            let _ = r.register_setting(SettingSpec::choice(
                opt.key,
                m::label_key(opt.key),
                options,
                defaults.choice_index(i),
            ));
        }
        let map = r.item_key("minecraft:filled_map");
        r.item_part(map, FilledMap);
    }

    /// The player changed an option on the page.
    fn setting_changed(&self, host: &mut dyn ClientHost, _: &mut SettingChangedEvent<'_>) {
        m::set_settings(read(&*host));
    }

    /// Each tick, the title screen too: the settings, and the pictures of the
    /// maps drawn since the last one (a map being explored fills in).
    fn client_tick_post(&self, host: &mut dyn ClientHost, _: &mut ClientTickPostEvent) {
        m::set_settings(read(&*host));
        let maps: Vec<_> = m::take_wanted().into_iter().map(|id| (id, picture(&*host, id))).collect();
        if !maps.is_empty() {
            m::set_maps(|| host.map_palette(), maps);
        }
    }

    /// The resource packs' textures are in (at the start and after each
    /// reload): the ones the slot's frame and glass are cut from, and the
    /// size of the tooltip's map background.
    fn texture_atlas_stitched(&self, host: &mut dyn ClientHost, event: &mut TextureAtlasStitchedEvent) {
        if event.atlas != TextureAtlas::Gui {
            return;
        }
        m::set_sprites(&m::FrameSprites {
            map: texture(&*host, "item/map"),
            filled: texture(&*host, "item/filled_map"),
            glass: texture(&*host, "block/glass"),
        });
        let region = Identifier::parse(CHECKER).ok().and_then(|id| host.gui_sprite(&id));
        m::set_checker(region.map(|r| r.size.map(|side| side as f32)));
    }
}

/// The filled map item: its tooltip picture and its slot picture.
struct FilledMap;

#[mod_api::horizon_part]
impl ItemPart for FilledMap {
    /// A map's tooltip asks for space below its lines for the picture, when the
    /// client has the map and the settings show it.
    fn tooltip_component(&self, host: &dyn ClientHost, event: &mut TooltipComponentEvent<'_>) -> Option<[f32; 2]> {
        let id = map_id(event.stack)?;
        want(host, id);
        m::with_map(id, |_, _| ())?;
        let settings = m::current();
        let side = settings.tooltip_side(host.modifiers().shift())?;
        let space = m::tooltip_space(side, settings.get(m::o::PAPER) == 2);
        m::claim(id);
        Some(space)
    }

    /// The tooltip's picture, in the space `tooltip_component` asked for.
    fn tooltip_component_draw(&self, host: &dyn ClientHost, event: &mut TooltipComponentDrawEvent<'_>) {
        let Some(id) = map_id(event.stack) else {
            return;
        };
        // Only a tooltip this mod asked space for, for this map. Not by size:
        // `event.size` is the whole tooltip's (the name lines too), not the picture's.
        if !m::claimed(id) {
            return;
        }
        want(host, id);
        let settings = m::current();
        let Some(side) = settings.tooltip_side(true) else {
            return;
        };
        let bg = settings.get(m::o::PAPER);
        let draw = &mut *event.draw;
        let top = event.origin;
        m::with_map(id, |map, palette| {
            let (map_at, map_side) = if bg == 2 {
                let pad = m::tooltip_pad(side);
                let total = side + 2.0 * pad;
                let [sw, sh] = m::checker_size().unwrap_or([64.0, 64.0]);
                let back = [top[0], top[1], total, total];
                if !draw.sprite(CHECKER, [0.0, 0.0, sw, sh], back, None) {
                    draw.fill(back, m::PAPER);
                }
                ([top[0] + pad, top[1] + pad], side)
            } else {
                if bg == 1 {
                    draw.fill([top[0], top[1], side, side], m::PAPER);
                }
                (top, side)
            };
            let cells = (map_side.round() as usize).min(m::MAP_SIZE);
            for (rect, argb) in m::picture(&map.colors, palette, map_at, map_side, cells) {
                draw.fill(rect, argb);
            }
        });
    }

    /// A map's slot (hotbar, inventory, containers): its picture over the
    /// plain map icon, when the client has the map, then the stack's count
    /// again on top (the game drew it before this).
    fn item_decorations(&self, host: &dyn ClientHost, event: &mut ItemDecorationsEvent<'_>) {
        let settings = m::current();
        if settings.get(m::o::SLOT) == 0 {
            return;
        }
        let Some(id) = map_id(event.stack) else {
            return;
        };
        want(host, id);
        let (x, y) = (event.x, event.y);
        let draw = &mut *event.draw;
        let style = settings.get(m::o::SLOT_STYLE);
        let high_res = settings.get(m::o::SLOT_RES) == 1;
        let glass = settings.get(m::o::LOCKED_GLASS) == 1;
        let drawn = m::with_map(id, |map, _| map.locked).map(|map_locked| {
            let locked = glass && (map_locked || locking(event.stack));
            let (item_rects, full_rects) = if style == 2 || locked {
                m::slot_overlays([x, y], locked)
            } else {
                (Vec::new(), Vec::new())
            };
            if style == 2 && !item_rects.is_empty() {
                let (paper, paper_color) = m::tilted_paper_quad([x, y]);
                draw.quad(paper, paper_color);
                let cells = if high_res { m::SLOT_HIGH_CELLS } else { 13 };
                m::with_tilted_slot(id, [x, y], cells, |quad, argb| {
                    draw.quad(quad, argb);
                });
                for (rect, argb) in item_rects {
                    draw.fill(rect, argb);
                }
            } else {
                // "As map item" falls back to the full slot until the map's textures are in.
                let edged = style != 0;
                let paper = settings.get(m::o::PAPER) != 0;
                m::with_flat_slot(id, [x, y], edged, paper, high_res, |rect, argb| {
                    draw.fill(rect, argb);
                });
                for (rect, argb) in full_rects {
                    draw.fill(rect, argb);
                }
            }
        });
        // The count, as vanilla draws it: right-aligned at the slot's bottom right, with its shadow.
        let count = event.stack.count();
        if drawn.is_some() && count > 1 {
            let text = count.to_string();
            let width = host.text_width(&Text::literal(text.as_str())).unwrap_or(6) as f32;
            draw.text(&text, [x + 19.0 - 2.0 - width, y + 6.0 + 3.0], 0xFF_FF_FF_FF, true);
        }
    }
}
