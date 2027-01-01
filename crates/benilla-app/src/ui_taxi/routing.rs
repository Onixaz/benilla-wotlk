//! The taxi map's data: the DBC catalogs, the reference's map projection and route search, and
//! the node list they build.

use benilla_ui::frames::taxi::routing::{
    barred_for_team, project, tier_fare, walk_routes, ResolvedTaxiNode, TaxiFares, TaxiGraph,
    NO_PATH_LENGTH,
};
use std::collections::HashMap;

use benilla_formats::{
    load_map_catalog, load_taxi_nodes, load_taxi_path_nodes, load_taxi_paths,
    load_world_map_continent_catalog, load_world_map_transform_catalog, MapCatalog, TaxiNode,
    TaxiNodes, TaxiPathNodes, TaxiPaths, WorldMapContinentCatalog, WorldMapTransformCatalog,
};

use bevy::prelude::*;

use benilla_ui::script::{TaxiNodeType, TaxiUiNode};

use benilla_assets::{LockRecover, WorldAssets};

/// `TaxiNodes.dbc`, `TaxiPath.dbc` (the direct hops and their fares), `TaxiPathNode.dbc` (each
/// hop's points, which its length sums), `WorldMapContinent.dbc`
/// (each continent's taxi-map rect, its `taxi_min`/`taxi_max`), `WorldMapTransforms.dbc` (the
/// regions of map 530 drawn on the Eastern Kingdoms and Kalimdor) and `Map.dbc` (each map's
/// `ExpansionID`).
#[derive(Resource)]
pub(crate) struct TaxiCatalogs {
    nodes: TaxiNodes,
    pub(super) paths: TaxiPaths,
    path_nodes: TaxiPathNodes,
    continents: WorldMapContinentCatalog,
    transforms: WorldMapTransformCatalog,
    maps: MapCatalog,
}

impl TaxiCatalogs {
    /// The known-node mask's word count, `max TaxiNodes id / 64 + 1` (`0x593904`): 7 on 3.3.5a.
    pub(super) fn mask_words(&self) -> usize {
        (self.nodes.max_id() >> 6) as usize + 1
    }
}

/// Load [`TaxiCatalogs`] at startup, once the patch chain is open.
pub(super) fn load_taxi_catalogs(world_assets: Option<Res<WorldAssets>>, mut commands: Commands) {
    let Some(assets) = world_assets else {
        return;
    };
    let mut chain = assets.chain.lock_recover();
    let loaded = TaxiCatalogs::load(&mut chain);
    drop(chain);
    match loaded {
        Ok(cat) => {
            info!(
                "ui_taxi: catalogs loaded — {} nodes, {} paths, {} continents",
                cat.nodes.len(),
                cat.paths.len(),
                cat.continents.len()
            );
            commands.insert_resource(cat);
        }
        Err(e) => error!("ui_taxi: DBC catalogs failed to load, taxi map disabled: {e:#}"),
    }
}

impl TaxiCatalogs {
    /// The six tables off the patch chain.
    pub(super) fn load(chain: &mut benilla_formats::Chain) -> anyhow::Result<Self> {
        Ok(Self {
            nodes: load_taxi_nodes(chain)?,
            paths: load_taxi_paths(chain)?,
            path_nodes: load_taxi_path_nodes(chain)?,
            continents: load_world_map_continent_catalog(chain)?,
            transforms: load_world_map_transform_catalog(chain)?,
            maps: load_map_catalog(chain)?,
        })
    }

    /// The map a node draws on and its position there: the world map transform (`0x543920`) on
    /// its `ContinentID` and world `(x, y)`, as the map's setup (`0x5932e0`), its node position
    /// reads (`0x590690`, `0x5906d0`) and its route lines (`0x591ad0`) take it. Silvermoon's map
    /// 530 position lands on the Eastern Kingdoms, the Exodar's on Kalimdor.
    fn node_on_map(&self, node: &TaxiNode) -> (u32, f32, f32) {
        let (map_id, x, y, _dungeon) =
            self.transforms
                .transform_position(node.map_id, node.pos[0], node.pos[1]);
        (map_id, x, y)
    }

    /// A hop's length, as the reference measures it (`0x592580`): the length of the direct hop's
    /// `TaxiPathNode` points, each through the world map transform on its own map, summed into
    /// an f32 point by point (`fsqrt`, `fadd dword`, `fstp dword`); [`NO_PATH_LENGTH`] with no hop
    /// or no points. The squares are summed in f64 here, where the reference keeps them on the x87
    /// stack.
    fn path_length(&self, from: u32, to: u32) -> f32 {
        let Some(points) = self
            .paths
            .between(from, to)
            .and_then(|hop| self.path_nodes.path(hop.id))
        else {
            return NO_PATH_LENGTH;
        };
        let at = |p: &benilla_formats::TaxiPathNode| {
            let (_, x, y, _) = self
                .transforms
                .transform_position(p.map_id, p.pos[0], p.pos[1]);
            (f64::from(x), f64::from(y), f64::from(p.pos[2]))
        };
        let mut distance = 0.0f32;
        for w in points.windows(2) {
            let ((px, py, pz), (x, y, z)) = (at(&w[0]), at(&w[1]));
            let (dx, dy, dz) = (x - px, y - py, z - pz);
            distance = ((dy * dy + dz * dz + dx * dx).sqrt() + f64::from(distance)) as f32;
        }
        distance
    }
}

/// The listed nodes, as the taxi map's setup (`0x5932e0`) lists them: the map is the one the
/// current node draws on, through `WorldMapTransforms`, and its `WorldMapContinent` row gives the
/// rect, refusing the map without a row or with a zero span. A known node is listed, in id order,
/// when it draws on that map and its own map's `ExpansionID` is within the account's; the setup
/// clears every other bit from the node mask, so a route never passes through an unlisted node,
/// as the route walk walks the listed table alone. Positions and route segments are the
/// transformed ones.
///
/// The routes are the walk's ([`walk_routes`]). Each listed node then reads as the stock Lua
/// queries read it:
/// - The current node is `Current`, with no segment and fare 0.
/// - A node the walk never reached is typed `NONE` (`0x590cae`), which stock `TaxiFrame.lua`
///   hides, with no route line (`0x591afc`). Its `DISTANT` type is never produced.
/// - A node with a direct `TaxiPath` hop from the current one draws that one segment (`0x591ad0`;
///   `GetNumRoutes` is 1), costs that hop's fare less the discount, and flies it (`TakeTaxiNode`,
///   `0x5914b0`), whatever chain the walk found shorter.
/// - Any other reached node draws its chain's segments, costs the chain's sum at the fare tier,
///   and flies the chain.
///
/// The fares are 0 without [`TaxiFares`], as `TaxiNodeCost` returns 0 when the player or the
/// flight master does not resolve. The route's own fare is the chain's tier-0 sum, the raw fare,
/// for the activate's log.
///
/// `player_group` is the player's `FactionTemplate` group, for the walk's team check
/// ([`barred_for_team`]), and `account_expansion` the account's expansion byte from
/// `SMSG_AUTH_RESPONSE`.
pub(super) fn build_nodes(
    current: u32,
    known: &benilla_protocol::messages::TaxiMask,
    cat: &TaxiCatalogs,
    fares: Option<TaxiFares>,
    player_group: Option<u32>,
    account_expansion: u8,
) -> Option<(u32, Vec<TaxiUiNode>, Vec<ResolvedTaxiNode>)> {
    let (map_id, _, _) = cat.node_on_map(cat.nodes.get(current)?);
    let cont = cat.continents.get(map_id)?;
    if cont.taxi_max.0 - cont.taxi_min.0 == 0.0 || cont.taxi_max.1 - cont.taxi_min.1 == 0.0 {
        return None;
    }
    // The walk over the mask: each listed node with its transformed `(x, y)`.
    let mut rows: Vec<(&TaxiNode, (f32, f32))> = cat
        .nodes
        .rows()
        .filter(|n| known.is_known(n.id))
        .filter(|n| cat.maps.expansion(n.map_id) <= u32::from(account_expansion))
        .filter_map(|n| {
            let (on, x, y) = cat.node_on_map(n);
            (on == map_id).then_some((n, (x, y)))
        })
        .collect();
    rows.sort_by_key(|(n, _)| n.id);
    // No listed node, no map: the setup returns before `TAXIMAP_OPENED`.
    if rows.is_empty() {
        return None;
    }
    let ids: Vec<u32> = rows.iter().map(|(n, _)| n.id).collect();
    let pos: HashMap<u32, (f32, f32)> = rows
        .iter()
        .map(|(n, (x, y))| (n.id, project(cont, *x, *y)))
        .collect();
    let by_id: HashMap<u32, &TaxiNode> = rows.iter().map(|(n, _)| (n.id, *n)).collect();

    let hop = |from: u32, to: u32| cat.paths.between(from, to).map(|p| p.cost);
    let length = |from: u32, to: u32| cat.path_length(from, to);
    let barred = |id: u32| {
        by_id
            .get(&id)
            .is_some_and(|n| barred_for_team(player_group, n))
    };
    let walked = walk_routes(
        &TaxiGraph {
            ids: &ids,
            hop: &hop,
            length: &length,
            barred: &barred,
        },
        current,
    );

    let segment = |a: u32, b: u32| {
        let ((ax, ay), (bx, by)) = (pos.get(&a)?, pos.get(&b)?);
        Some([*ax, *ay, *bx, *by])
    };
    let mut ui = Vec::new();
    let mut resolved = Vec::new();
    for ((n, _), walk) in rows.iter().zip(walked) {
        let direct = cat.paths.between(current, n.id).map(|p| p.cost);
        let node_type = if n.id == current {
            TaxiNodeType::Current
        } else if walk.path.is_none() {
            TaxiNodeType::Unreached
        } else {
            TaxiNodeType::Reachable
        };
        // The line count (`0x5911c0`): 1 over a direct hop, else the hops less one, 999999 hops unwalked.
        let hops = walk.path.as_ref().map_or(999_999, |p| p.len() as i64);
        let num_routes = if direct.is_some() { 1 } else { hops - 1 };
        // The route lines (`0x591ad0`): none unreached, the one hop over a direct one, else the chain's.
        let routes: Vec<[f32; 4]> = match (&walk.path, direct) {
            (None, _) => Vec::new(),
            (Some(_), Some(_)) => segment(current, n.id).into_iter().collect(),
            (Some(path), None) => path
                .windows(2)
                .filter_map(|w| segment(w[0], w[1]))
                .collect(),
        };
        let chain = match (&walk.path, direct) {
            (_, Some(_)) => vec![current, n.id],
            (Some(path), None) => path.clone(),
            (None, None) => Vec::new(),
        };
        let row = ResolvedTaxiNode {
            id: n.id,
            direct,
            cost: direct.unwrap_or_else(|| tier_fare(&walk.costs, 0)),
            path: walk.path,
            costs: walk.costs,
            chain,
        };
        ui.push(TaxiUiNode {
            name: n.name.clone(),
            node_type,
            pos: pos[&n.id],
            cost: fares.map_or(0, |f| u32::try_from(row.fare(f)).unwrap_or(0)),
            routes,
            num_routes,
        });
        resolved.push(row);
    }
    Some((map_id, ui, resolved))
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::TaxiMask;

    /// No discount, tier 0: the raw fares.
    const NEUTRAL: Option<TaxiFares> = Some(TaxiFares {
        discount: 0.0,
        tier: 0,
    });

    fn mask_of(ids: &[u32]) -> TaxiMask {
        let mut mask = TaxiMask::default();
        for &id in ids {
            mask.set(id);
        }
        mask
    }

    /// The real Stormwind (2) to Sentinel Hill (4) hop, `TaxiPath` id 6 at 110 copper; with every
    /// node known, the ones Stormwind cannot route to are left out.
    #[test]
    fn build_nodes_classifies_a_real_known_hop() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let cat = TaxiCatalogs::load(&mut chain).expect("taxi DBCs");
        let (map_id, ui, resolved) =
            build_nodes(2, &mask_of(&[2, 4]), &cat, NEUTRAL, None, 2).expect("map builds");
        assert_eq!(map_id, 0, "the continent is the nearest node's own map");
        assert_eq!(ui.len(), 2, "only the two known EK nodes are visible");

        let sw_idx = ui
            .iter()
            .position(|n| n.name == "Stormwind, Elwynn")
            .expect("Stormwind visible");
        assert_eq!(ui[sw_idx].node_type, TaxiNodeType::Current);
        assert_eq!(resolved[sw_idx].id, 2);

        let sh_idx = ui
            .iter()
            .position(|n| n.name == "Sentinel Hill, Westfall")
            .expect("Sentinel Hill visible");
        assert_eq!(ui[sh_idx].node_type, TaxiNodeType::Reachable);
        assert_eq!(ui[sh_idx].cost, 110);
        assert_eq!(ui[sh_idx].routes.len(), 1);
        assert_eq!(resolved[sh_idx].chain, vec![2, 4]);
        assert_eq!(resolved[sh_idx].cost, 110);

        // Every node known: the Horde-only stops (Grom'gol, Kargath) have no route from Stormwind,
        // listed but typed `NONE`, with no line and the unwalked fare.
        let all_known = TaxiMask(vec![u64::MAX; 7]);
        let (_, ui, resolved) =
            build_nodes(2, &all_known, &cat, NEUTRAL, None, 2).expect("map builds");
        let unreached: Vec<usize> = (0..ui.len())
            .filter(|&i| ui[i].node_type == TaxiNodeType::Unreached)
            .collect();
        assert!(
            !unreached.is_empty(),
            "some all-known EK nodes are unroutable from Stormwind"
        );
        for i in unreached {
            assert!(ui[i].routes.is_empty() && resolved[i].path.is_none());
            if resolved[i].direct.is_none() {
                assert_eq!(ui[i].num_routes, 999_998, "the unwalked hop count less one");
                assert_eq!(ui[i].cost, 999_999, "the unwalked fare");
            }
        }
        assert!(
            ui.iter().all(|n| n.node_type != TaxiNodeType::Distant),
            "the DISTANT classification is a dead branch — never produced"
        );
    }

    /// A node's id by its `TaxiNodes` name.
    fn node_named(cat: &TaxiCatalogs, name: &str) -> u32 {
        cat.nodes
            .rows()
            .find(|n| n.name == name)
            .unwrap_or_else(|| panic!("no TaxiNodes row {name:?}"))
            .id
    }

    /// The map's setup (`0x5932e0`) through `WorldMapTransforms`: Silvermoon's flight master, on
    /// map 530, opens the Eastern Kingdoms map with Tranquillien, the Exodar's opens Kalimdor with
    /// Blood Watch, and Shattrath's Outland map lists neither even with every node known. Each
    /// listed node sits where its transformed position projects on its map's rect.
    #[test]
    fn the_blood_elf_and_draenei_flight_points_open_on_their_continents() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let cat = TaxiCatalogs::load(&mut chain).expect("taxi DBCs");
        let silvermoon = node_named(&cat, "Silvermoon City");
        let tranquillien = node_named(&cat, "Tranquillien, Ghostlands");
        let exodar = node_named(&cat, "The Exodar");
        let blood_watch = node_named(&cat, "Blood Watch, Bloodmyst Isle");
        let shattrath = node_named(&cat, "Shattrath, Terokkar Forest");
        let all_known = TaxiMask(vec![u64::MAX; cat.mask_words()]);
        let names = |ui: &[TaxiUiNode]| ui.iter().map(|n| n.name.clone()).collect::<Vec<_>>();

        // Silvermoon: the Eastern Kingdoms, Tranquillien reachable, at its transformed spot.
        let known = mask_of(&[silvermoon, tranquillien]);
        let (map_id, ui, resolved) =
            build_nodes(silvermoon, &known, &cat, NEUTRAL, None, 2).expect("map builds");
        assert_eq!(
            map_id, 0,
            "Silvermoon's map 530 position draws on the Eastern Kingdoms"
        );
        assert_eq!(names(&ui), ["Silvermoon City", "Tranquillien, Ghostlands"]);
        assert_eq!(ui[0].node_type, TaxiNodeType::Current);
        assert_eq!(ui[1].node_type, TaxiNodeType::Reachable);
        assert_eq!(resolved[1].chain, vec![silvermoon, tranquillien]);
        let ek = cat.continents.get(0).expect("the Eastern Kingdoms row");
        let n = cat.nodes.get(tranquillien).unwrap();
        let (_, x, y, _) = cat
            .transforms
            .transform_position(n.map_id, n.pos[0], n.pos[1]);
        assert_eq!(
            ui[1].pos,
            project(ek, x, y),
            "the transformed position, on the EK rect"
        );
        for (u, v) in ui.iter().map(|n| n.pos) {
            assert!(
                (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v),
                "on the map ({u}, {v})"
            );
        }
        assert_eq!(
            ui[1].routes,
            vec![[ui[0].pos.0, ui[0].pos.1, ui[1].pos.0, ui[1].pos.1]]
        );

        // Every node known from Silvermoon: Outland's stay off the Eastern Kingdoms map.
        let (_, ui, _) =
            build_nodes(silvermoon, &all_known, &cat, NEUTRAL, None, 2).expect("map builds");
        assert!(!names(&ui).contains(&"Shattrath, Terokkar Forest".to_string()));

        // The Exodar: Kalimdor, Blood Watch reachable.
        let known = mask_of(&[exodar, blood_watch]);
        let (map_id, ui, _) =
            build_nodes(exodar, &known, &cat, NEUTRAL, None, 2).expect("map builds");
        assert_eq!(map_id, 1, "the Exodar's map 530 position draws on Kalimdor");
        assert_eq!(names(&ui), ["Blood Watch, Bloodmyst Isle", "The Exodar"]);
        assert_eq!(ui[0].node_type, TaxiNodeType::Reachable);

        // Shattrath, every node known: Outland, with none of the transformed nodes.
        let (map_id, ui, _) =
            build_nodes(shattrath, &all_known, &cat, NEUTRAL, None, 2).expect("map builds");
        assert_eq!(map_id, 530);
        let listed = names(&ui);
        for gone in [
            "Silvermoon City",
            "Tranquillien, Ghostlands",
            "The Exodar",
            "Blood Watch, Bloodmyst Isle",
            "Shattered Sun Staging Area",
        ] {
            assert!(
                !listed.contains(&gone.to_string()),
                "{gone} is not on Outland's map"
            );
        }
        assert!(listed.contains(&"Shattrath, Terokkar Forest".to_string()));
    }

    /// The setup clears a known node whose own map's `ExpansionID` is past the account's: on a
    /// classic account (0) Silvermoon's map lists no node at all, and a map with none never opens.
    #[test]
    fn a_node_on_a_map_past_the_accounts_expansion_is_not_listed() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let cat = TaxiCatalogs::load(&mut chain).expect("taxi DBCs");
        let silvermoon = node_named(&cat, "Silvermoon City");
        let tranquillien = node_named(&cat, "Tranquillien, Ghostlands");
        let known = mask_of(&[silvermoon, tranquillien]);
        assert!(
            build_nodes(silvermoon, &known, &cat, NEUTRAL, None, 0).is_none(),
            "map 530 is expansion 1, so nothing is listed and the map does not open"
        );
        let (_, ui, _) =
            build_nodes(silvermoon, &known, &cat, NEUTRAL, None, 1).expect("map builds");
        assert!(ui.iter().any(|n| n.name == "Tranquillien, Ghostlands"));
    }

    /// The direct line (`0x591ad0`): from Ironforge, with every node known, the walk's
    /// shortest chain to Stormwind runs through Thorium Point (the path-length sum), but a direct
    /// `TaxiPath` hop joins the two, so the map draws that one segment, shows its fare and flies
    /// it. Every other node with a direct hop draws one segment too.
    #[test]
    fn a_node_with_a_direct_hop_draws_one_line_whatever_the_shortest_chain() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let cat = TaxiCatalogs::load(&mut chain).expect("taxi DBCs");
        let (ironforge, stormwind) = (6, 2);
        let all_known = TaxiMask(vec![u64::MAX; cat.mask_words()]);
        let (_, ui, resolved) =
            build_nodes(ironforge, &all_known, &cat, NEUTRAL, None, 2).expect("map builds");
        let at = |name: &str| ui.iter().position(|n| n.name == name).expect(name);
        let (if_idx, sw_idx) = (at("Ironforge, Dun Morogh"), at("Stormwind, Elwynn"));

        // The walk itself detours.
        // Each listed node's id is its chain's last; names repeat (two Thorium Points).
        let ids: Vec<u32> = resolved.iter().map(|r| r.id).collect();
        let hop = |a: u32, b: u32| cat.paths.between(a, b).map(|p| p.cost);
        let length = |a: u32, b: u32| cat.path_length(a, b);
        let walked = walk_routes(
            &TaxiGraph {
                ids: &ids,
                hop: &hop,
                length: &length,
                barred: &|_| false,
            },
            ironforge,
        );
        let detour = walked[sw_idx].path.as_ref().expect("Stormwind is reached");
        assert!(
            detour.len() > 2,
            "the shortest chain by path length is not the direct hop: {detour:?}"
        );

        // The map draws, prices and flies the direct hop.
        let direct = cat
            .paths
            .between(ironforge, stormwind)
            .expect("a direct hop");
        let (a, b) = (ui[if_idx].pos, ui[sw_idx].pos);
        assert_eq!(ui[sw_idx].routes, vec![[a.0, a.1, b.0, b.1]]);
        assert_eq!(ui[sw_idx].cost, direct.cost);
        assert_eq!(resolved[sw_idx].chain, vec![ironforge, stormwind]);
        assert_eq!(resolved[sw_idx].cost, direct.cost);

        for (i, n) in ui.iter().enumerate() {
            let id = ids[i];
            if id != ironforge && cat.paths.between(ironforge, id).is_some() {
                assert_eq!(n.routes.len(), 1, "{} has a direct hop", n.name);
                assert_eq!(resolved[i].chain, vec![ironforge, id]);
            }
        }
    }

    /// The chain is the shortest by its hops' `TaxiPathNode` lengths, not by the straight lines
    /// between nodes: Shattrath to the Sanctum of the Stars, every node known, flies Allerian
    /// Stronghold and Wildhammer Stronghold (the straight-line search took Stonebreaker Hold and
    /// Shadowmoon Village).
    #[test]
    fn a_multi_hop_route_is_the_shortest_by_path_length() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let cat = TaxiCatalogs::load(&mut chain).expect("taxi DBCs");
        let shattrath = node_named(&cat, "Shattrath, Terokkar Forest");
        let sanctum = node_named(&cat, "Sanctum of the Stars, Shadowmoon Valley");
        let all_known = TaxiMask(vec![u64::MAX; cat.mask_words()]);
        let (_, ui, resolved) =
            build_nodes(shattrath, &all_known, &cat, NEUTRAL, None, 2).expect("map builds");
        let i = ui
            .iter()
            .position(|n| n.name == "Sanctum of the Stars, Shadowmoon Valley")
            .expect("listed");
        assert_eq!(
            resolved[i].chain,
            vec![
                shattrath,
                node_named(&cat, "Allerian Stronghold, Terokkar Forest"),
                node_named(&cat, "Wildhammer Stronghold, Shadowmoon Valley"),
                sanctum,
            ]
        );
        assert_eq!(ui[i].routes.len(), 3, "one segment a hop");
    }
}
