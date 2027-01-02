use mlua::{Function, Lua, ObjectLike, Table};

use crate::framexml::{self, Element};
use crate::script::anim::{self, lua as anim_lua, Kind, OriginPoint};

use super::{children_named, Loader, TemplateReport};

/// A virtual node held for one load (`0x812ce0`): found by the whole `inherits` text, no list, and
/// locked until dropped (`0x812d20`), so a load that reaches the same name again is refused.
pub(crate) struct HeldTemplate<'a> {
    lua: &'a Lua,
    key: String,
    node: Element,
}

/// Why [`HeldTemplate::acquire`] gave no node, in the reference's words.
const MISSING: &str = "Couldn't find inherited node";
const RECURSIVE: &str = "Recursively inherited node";

impl<'a> HeldTemplate<'a> {
    pub(crate) fn acquire(lua: &'a Lua, name: &str) -> Result<Self, &'static str> {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let templates = model.framexml_templates.borrow();
        let node = templates
            .get(name)
            .or_else(|| {
                templates
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v)
            })
            .ok_or(MISSING)?;
        let key = name.to_ascii_lowercase();
        if !model.framexml_held.borrow_mut().insert(key.clone()) {
            return Err(RECURSIVE);
        }
        Ok(Self {
            lua,
            key,
            node: node.clone(),
        })
    }

    /// The name the node was registered under.
    fn name(&self) -> &str {
        self.node.name().unwrap_or(&self.key)
    }
}

impl Drop for HeldTemplate<'_> {
    fn drop(&mut self) {
        if let Some(model) = self.lua.app_data_ref::<crate::script::ModelCell>() {
            model.framexml_held.borrow_mut().remove(&self.key);
        }
    }
}

/// `CreateAnimationGroup`'s template on the group it just made (`0x49e350`): the node's load, then
/// the post-load. `$parent` in the template is the group's name, else its owner's.
pub(crate) fn apply_group_template(
    lua: &Lua,
    owner: &Table,
    group: &Table,
    template: &HeldTemplate,
) -> mlua::Result<TemplateReport> {
    let gid = crate::script::object::decode_id(group)?;
    let mut loader = Loader::for_template(lua);
    let base = anim_lua::name_base(&loader.model(), gid);
    let dbg = format!("CreateAnimationGroup(inherits=\"{}\")", template.name());
    loader.load_group_node(&template.node, owner, group, gid, &base, &dbg)?;
    post_load_group(lua, gid);
    Ok(TemplateReport::of(loader.report))
}

/// `CreateAnimation`'s template on the animation it just made (`0x4a7e00`): the node's load, then
/// its post-load.
pub(crate) fn apply_anim_template(
    lua: &Lua,
    aid: u32,
    anim: &Table,
    template: &HeldTemplate,
) -> TemplateReport {
    let mut loader = Loader::for_template(lua);
    let dbg = format!("CreateAnimation(inherits=\"{}\")", template.name());
    let base = anim_lua::name_base(&loader.model(), aid);
    loader.load_anim(&template.node, aid, anim, &base, &dbg);
    post_load_anim(lua, aid);
    TemplateReport::of(loader.report)
}

/// `CreateControlPoint`'s template on the point it just made (`0x4a7bf0`): the node's load alone.
pub(crate) fn apply_point_template(
    lua: &Lua,
    path: &Table,
    pid: u32,
    point: &Table,
    template: &HeldTemplate,
) -> TemplateReport {
    let mut loader = Loader::for_template(lua);
    loader.load_point(&template.node, pid, point, path);
    TemplateReport::of(loader.report)
}

/// An animation's post-load (`0x497e40`): its `OnLoad`, after a Path has ordered its control points
/// (`0x49c040`).
fn post_load_anim(lua: &Lua, aid: u32) {
    crate::script::model_mut_of(lua).anims.build_spline(aid);
    anim_lua::fire(lua, aid, "OnLoad", Vec::new());
}

/// The group's post-load (`0x49c2a0`): each animation's own, one made by an earlier `OnLoad`
/// included, then the sort and the group's `OnLoad`.
fn post_load_group(lua: &Lua, gid: u32) {
    let at = |i: usize| {
        let model = crate::script::model_mut_of(lua);
        let group = model.anims.groups.get(&gid)?;
        group.anims.get(i).copied()
    };
    let mut i = 0;
    while let Some(aid) = at(i) {
        post_load_anim(lua, aid);
        i += 1;
    }
    anim_lua::sort(lua, gid);
    anim_lua::fire(lua, gid, "OnLoad", Vec::new());
}

impl Loader<'_> {
    /// `<Animations>` (`0x4883f0`), right after the region's `parentKey`: each `<AnimationGroup>`
    /// built, loaded and posted at once (`0x816000`), so its `OnLoad` runs inside the owner's load.
    /// `$parent` in a group's name is the owner's name, and in an animation's the group's (named
    /// over the script parent).
    pub(super) fn apply_animations(
        &mut self,
        el: &Element,
        owner: &Table,
        owner_name: &str,
        dbg: &str,
    ) {
        for animations in children_named(el, "Animations") {
            for node in &animations.children {
                if !node.tag.eq_ignore_ascii_case("AnimationGroup") {
                    self.report.warnings.push(format!(
                        "{dbg}: Unknown child node in Animations element: {}",
                        node.tag
                    ));
                    continue;
                }
                if let Err(e) = self.load_group(node, owner, owner_name, dbg) {
                    self.report_error(format!("{dbg}: <AnimationGroup>: {e}"), &e);
                }
            }
        }
    }

    /// One `<AnimationGroup>` (`0x816000`): its name (`0x497770`), its load and its post-load.
    fn load_group(
        &mut self,
        node: &Element,
        owner: &Table,
        owner_name: &str,
        dbg: &str,
    ) -> mlua::Result<()> {
        let lua = self.lua;
        let name = node
            .name()
            .map(|raw| framexml::resolve_name(raw, owner_name));
        let who = anim_lua::owner_of(lua, owner)?;
        let group = anim_lua::create_group(lua, who, name.clone())?;
        let gid = crate::script::object::decode_id(&group)?;
        let base = name.unwrap_or_else(|| owner_name.to_string());
        self.load_group_node(node, owner, &group, gid, &base, dbg)?;
        post_load_group(lua, gid);
        Ok(())
    }

    /// The template `node` inherits, held for its load. A name that gives none warns in the
    /// reference's words and the load goes on without it (`0x49a060`, `0x49b810`).
    fn hold_inherited<'l>(
        lua: &'l Lua,
        node: &Element,
        warnings: &mut Vec<String>,
    ) -> Option<HeldTemplate<'l>> {
        let inherits = node.attr("inherits").filter(|i| !i.is_empty())?;
        HeldTemplate::acquire(lua, inherits)
            .map_err(|why| warnings.push(format!("{why}: {inherits}")))
            .ok()
    }

    /// A group's load of one node (`0x49a060`): the node it inherits first, through this same load,
    /// then its own attributes and children in order, each animation named and loaded as it is made
    /// (`0x4977b0`).
    fn load_group_node(
        &mut self,
        node: &Element,
        owner: &Table,
        group: &Table,
        gid: u32,
        base: &str,
        dbg: &str,
    ) -> mlua::Result<()> {
        let lua = self.lua;
        if let Some(t) = Self::hold_inherited(lua, node, &mut self.report.warnings) {
            self.load_group_node(&t.node, owner, group, gid, base, dbg)?;
        }
        self.bind_parent_key(node, owner, group);
        if let Some(l) = node.attr("looping").filter(|l| !l.is_empty()) {
            if let Err(e) = group.call_method::<()>("SetLooping", l) {
                self.report
                    .warnings
                    .push(format!("{dbg}: Invalid looping value: {l} ({e})"));
            }
        }
        let num = |k: &str| {
            node.attr(k)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        // Written by every load, so a node without one clears its template's.
        let (x, y) = (num("initialOffsetX"), num("initialOffsetY"));
        group.call_method::<()>("SetInitialOffset", (x, y))?;
        for child in &node.children {
            let tag = child.tag.as_str();
            if tag.eq_ignore_ascii_case("Scripts") {
                self.load_anim_scripts(child, gid, true, base, dbg);
                continue;
            }
            let kind = match tag.to_ascii_lowercase().as_str() {
                "animation" | "alpha" | "translation" | "rotation" | "scale" | "path" => {
                    Kind::from_name(tag)
                }
                _ => continue,
            };
            let aname = child.name().map(|raw| framexml::resolve_name(raw, base));
            let (aid, anim) = anim_lua::xml_anim(lua, gid, kind, aname.clone())?;
            self.load_anim(child, aid, &anim, aname.as_deref().unwrap_or(base), dbg);
        }
        Ok(())
    }

    /// An animation's load of one node (`0x49b810`) and its kinds' (`0x49c170` Alpha, `0x49bb00`
    /// Translation, `0x49bc10` Rotation, `0x49bd20` Scale): the node it inherits first, through
    /// this same load. An alpha's change, a translation's offset and a scale's factors are written
    /// by every load; the rest only where the node has them.
    fn load_anim(&mut self, node: &Element, aid: u32, anim: &Table, base: &str, dbg: &str) {
        let num = |k: &str| node.attr(k).and_then(|v| v.trim().parse::<f64>().ok());
        let lua = self.lua;
        if let Some(t) = Self::hold_inherited(lua, node, &mut self.report.warnings) {
            self.load_anim(&t.node, aid, anim, base, dbg);
        }
        let group = crate::script::model_mut_of(lua)
            .anims
            .anims
            .get(&aid)
            .map(|a| a.group);
        if let Some(Ok(group)) = group.map(|g| anim_lua::wrapper(lua, g)) {
            self.bind_parent_key(node, &group, anim);
        }
        let mut warnings = Vec::new();
        let is_path;
        {
            let mut model = crate::script::model_mut_of(lua);
            let offset = |k: &str| num(k).unwrap_or(0.0) as f32;
            let offset = anim::kept_offset(&model, offset("offsetX"), offset("offsetY"));
            let Some(a) = model.anims.anims.get_mut(&aid) else {
                return;
            };
            if let Some(v) = num("startDelay") {
                a.start_delay = (v as f32).max(0.0);
            }
            if let Some(v) = num("endDelay") {
                a.end_delay = (v as f32).max(0.0);
            }
            if let Some(v) = num("duration") {
                a.duration = v as f32;
            }
            if let Some(v) = num("maxFramerate") {
                anim::set_max_framerate(a, v as f32);
            }
            if let Some(s) = node.attr("smoothing").filter(|s| !s.is_empty()) {
                match anim::SMOOTHING.iter().find(|k| k.0.eq_ignore_ascii_case(s)) {
                    Some(&(_, i, o)) => anim::set_smoothing(a, (i, o)),
                    None => warnings.push(format!("{dbg}: Invalid smoothing value: {s}")),
                }
            }
            // The warning quotes the attribute as written (`0x49ba89`).
            if let (Some(v), Some(text)) = (super::int_attr(node, "order"), node.attr("order")) {
                let order = v - 1;
                if !(0..=99).contains(&order) {
                    warnings.push(format!(
                        "{dbg}: Invalid order value: {text}. Order must be between 1 and 100."
                    ));
                }
                a.order = order.clamp(0, 99) as i32;
            }
            is_path = a.kind == Kind::Path;
            a.kind = match a.kind {
                Kind::Alpha(_) => {
                    let v = num("change").unwrap_or(0.0) as f32;
                    if !(-1.0..=1.0).contains(&v) {
                        warnings.push(format!("{dbg}: Invalid change value: {v}"));
                    }
                    Kind::Alpha((v.clamp(-1.0, 1.0) * 255.0) as i16)
                }
                Kind::Translation(..) => Kind::Translation(offset.0, offset.1),
                Kind::Rotation(was, o) => {
                    let r = num("radians")
                        .or_else(|| num("degrees").map(f64::to_radians))
                        .map_or(was, |r| r as f32);
                    Kind::Rotation(r, origin(node).unwrap_or(o))
                }
                Kind::Scale(_, _, o) => {
                    // `0x49bd20`: an absent factor reads 0, and the floor holds for both.
                    let mut factor = |key: &str| {
                        let v = num(key).unwrap_or(0.0) as f32;
                        // The warning quotes the attribute as written (`0x49bd90`).
                        if let Some(text) = node.attr(key).filter(|t| !t.is_empty() && v < 0.001) {
                            warnings.push(format!(
                                "{dbg}: Invalid {key} value: {text}. Value must be at least 0.001."
                            ));
                        }
                        anim::scale_factor(v)
                    };
                    let (x, y) = (factor("scaleX"), factor("scaleY"));
                    Kind::Scale(x, y, origin(node).unwrap_or(o))
                }
                k => k,
            };
        }
        self.report.warnings.extend(warnings);
        for scripts in children_named(node, "Scripts") {
            self.load_anim_scripts(scripts, aid, false, base, dbg);
        }
        if is_path {
            self.load_path(node, aid, anim, base, dbg);
        }
    }

    /// A Path's own part of its load (`0x49bf00`): the curve where the node has one, and a new
    /// control point, named (`0x499de0`) and loaded, for each in its first `<ControlPoints>`.
    fn load_path(&mut self, node: &Element, aid: u32, path: &Table, base: &str, dbg: &str) {
        if let Some(curve) = node.attr("curve").filter(|c| !c.is_empty()) {
            match anim::CURVES
                .iter()
                .position(|c| c.eq_ignore_ascii_case(curve))
            {
                Some(byte) => {
                    self.model().anims.curves.insert(aid, byte as u8);
                }
                None => self
                    .report
                    .warnings
                    .push(format!("{dbg}: Invalid curve value: {curve}")),
            }
        }
        let Some(points) = children_named(node, "ControlPoints").next() else {
            return;
        };
        for child in &points.children {
            if !child.tag.eq_ignore_ascii_case("ControlPoint") {
                self.report.warnings.push(format!(
                    "{dbg}: Unknown child node in ControlPoints element: {}",
                    child.tag
                ));
                continue;
            }
            let name = child
                .name()
                .filter(|n| !n.is_empty())
                .map(|raw| framexml::resolve_name(raw, base));
            match anim_lua::new_point(self.lua, aid, name) {
                Ok((pid, point)) => self.load_point(child, pid, &point, path),
                Err(e) => self.report_error(format!("{dbg}: <ControlPoint>: {e}"), &e),
            }
        }
    }

    /// A control point's load of one node (`0x4987e0`): the node it inherits first, then its
    /// `parentKey` and its offset, which every load writes. It reads no order.
    fn load_point(&mut self, node: &Element, pid: u32, point: &Table, path: &Table) {
        let lua = self.lua;
        if let Some(t) = Self::hold_inherited(lua, node, &mut self.report.warnings) {
            self.load_point(&t.node, pid, point, path);
        }
        self.bind_parent_key(node, path, point);
        let num = |k: &str| {
            node.attr(k)
                .and_then(|v| v.trim().parse::<f32>().ok())
                .unwrap_or(0.0)
        };
        let mut model = self.model();
        let offset = anim::kept_offset(&model, num("offsetX"), num("offsetY"));
        if let Some(p) = model.anims.points.get_mut(&pid) {
            p.offset = offset;
        }
    }

    /// An animation object's `<Scripts>` (`0x498370`, `0x497c30`): each handler compiled under its
    /// own wrapper, or read from `function=`.
    fn load_anim_scripts(
        &mut self,
        scripts: &Element,
        id: u32,
        group: bool,
        owner: &str,
        dbg: &str,
    ) {
        for handler in &scripts.children {
            let name = handler.tag.clone();
            let func: Option<Function> =
                if let Some(global) = handler.attr("function").filter(|f| !f.is_empty()) {
                    self.named_handler(global, &name, owner)
                } else if handler.body.is_empty() {
                    None
                } else {
                    let params = anim_lua::script_parameters(&name, group);
                    let source = format!("return function({params}) {} end", handler.body);
                    match self
                        .lua
                        .load(source.as_str())
                        .set_name(format!("*:{name}"))
                        .set_mode(mlua::ChunkMode::Text)
                        .into_function()
                        .and_then(|c| c.call::<Function>(()))
                    {
                        Ok(f) => Some(f),
                        Err(e) => {
                            self.report_error(format!("{dbg}: compiling <{name}>: {e}"), &e);
                            continue;
                        }
                    }
                };
            let target = match anim_lua::wrapper(self.lua, id) {
                Ok(t) => t,
                Err(e) => {
                    self.report_error(format!("{dbg}: {e}"), &e);
                    continue;
                }
            };
            if let Err(e) = target.call_method::<()>("SetScript", (name.clone(), func)) {
                self.report
                    .warnings
                    .push(format!("{dbg}: Unknown script element {name}: {e}"));
            }
        }
    }
}

/// `<Origin point="..."><Offset x y/></Origin>` of a Rotation or Scale.
fn origin(node: &Element) -> Option<OriginPoint> {
    let o = children_named(node, "Origin").next()?;
    let point = o
        .attr("point")
        .and_then(crate::script::object::point_from_str)
        .map_or("CENTER", crate::script::object::point_name);
    let (x, y) = children_named(o, "Offset")
        .next()
        .map(|off| {
            let f = |k: &str| {
                off.attr(k)
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0)
            };
            (f("x"), f("y"))
        })
        .unwrap_or((0.0, 0.0));
    Some(OriginPoint { point, x, y })
}
