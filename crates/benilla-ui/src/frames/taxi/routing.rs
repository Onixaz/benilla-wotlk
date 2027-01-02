//! The taxi map's projection, its route search and fares, and the error each refusal shows.

use benilla_formats::{TaxiNode, WorldMapContinent};
use benilla_protocol::messages::taxi_reply;

/// A node's world `(x, y)` on the taxi map's 0..1 space, as the reference computes it, with the
/// rect from `WorldMapContinent.dbc` fields 9-12 of the node's continent:
///
/// ```text
/// u = (Ymax − worldY) / (Xmax − Xmin)    ; world Y (west+) → horizontal, inverted
/// v = (worldX − Xmin) / (Ymax − Ymin)    ; world X (north+) → vertical, from BOTTOMLEFT
/// ```
///
/// The denominators are cross-axis; the reference's route projector uses same-axis ones, and the
/// two agree because every shipped continent's rect is square.
pub fn project(cont: &WorldMapContinent, world_x: f32, world_y: f32) -> (f32, f32) {
    let (min_x, min_y) = cont.taxi_min;
    let (max_x, max_y) = cont.taxi_max;
    let x = (max_y - world_y) / (max_x - min_x);
    let y = (world_x - min_x) / (max_y - min_y);
    (x, y)
}

/// The hop length (`0x592580`) of a hop with no `TaxiPath` row or no `TaxiPathNode`
/// points (`fld [0xa13b04]`, 1e11 as an f32).
pub const NO_PATH_LENGTH: f32 = 1.0e11;

/// The step the route walk (`0x5926c0`) takes off each fare tier's scale (`fsub [0x9f1958]`, the
/// f32 0.05).
const FARE_TIER_STEP: f32 = 0.05;

/// What the map's setup (`0x5932e0`) resets on each listed node: fares 999999, length 1e8, no
/// path.
const UNWALKED: Walked = Walked {
    path: None,
    costs: [999_999; 5],
    distance: 100_000_000.0,
};

/// What the route walk (`0x5926c0`) leaves on one listed node (its record's `+0x10` to `+0x2c`):
/// the chain from the current node (with its hop count, and the reached flag set with it), the
/// chain's fare at each of the five fare tiers and its length.
#[derive(Clone, Debug, PartialEq)]
pub struct Walked {
    pub path: Option<Vec<u32>>,
    pub costs: [i32; 5],
    distance: f32,
}

/// The graph the route walk (`0x592bb0`) covers: the listed nodes alone.
pub struct TaxiGraph<'a> {
    /// The listed node ids, in the order the walk visits them (the listed table, by id).
    pub ids: &'a [u32],
    /// The direct hop's fare, when a `TaxiPath` row joins the two (`0x590b60`).
    pub hop: &'a dyn Fn(u32, u32) -> Option<u32>,
    /// The hop's length (`0x592580`).
    pub length: &'a dyn Fn(u32, u32) -> f32,
    /// The node the walk returns on at once, its taxi mounts the other team's alone.
    pub barred: &'a dyn Fn(u32) -> bool,
}

/// The route walk (`0x592bb0`): the current node holds the chain of itself at length 0
/// and fare 0, and every direct hop out of it starts a [`extend_route`]. The start is the first
/// listed node holding the current id, else the first listed node, as the reference's search
/// leaves it.
pub fn walk_routes(graph: &TaxiGraph, current: u32) -> Vec<Walked> {
    let mut walked = vec![UNWALKED; graph.ids.len()];
    let start = graph.ids.iter().position(|&id| id == current).unwrap_or(0);
    walked[start] = Walked {
        path: Some(vec![current]),
        costs: [0; 5],
        distance: 0.0,
    };
    for (i, &to) in graph.ids.iter().enumerate() {
        if let Some(fare) = (graph.hop)(current, to) {
            extend_route(graph, &mut walked, i, start, fare);
        }
    }
    walked
}

/// One step of the route walk (`0x5926c0`), a depth-first relaxation: the node reached from
/// `parent` by a hop of fare `fare` takes the parent's chain plus itself when it has none yet or
/// the new length is shorter (an equal one keeps the first found), then walks every direct hop
/// out of it, in listed order. A node whose mounts are the other team's alone is never reached.
///
/// The length is the parent's plus the hop's, compared unrounded and stored as an f32 (`fadd`,
/// `fst dword`, `fcomp`). Each fare tier `j` adds the hop's fare times its scale, 1 at tier 0 and
/// 0.05 less at each next one: the product is stored as an f32 and rounded half to even (`fmul`,
/// `fstp dword`, `fistp`), and the next scale is the stored f32 scale less 0.05 (`fst dword`,
/// `fsub`), which the `fmul` takes unrounded. The x87 sums are taken in f64 here.
fn extend_route(graph: &TaxiGraph, walked: &mut [Walked], index: usize, parent: usize, fare: u32) {
    let id = graph.ids[index];
    if (graph.barred)(id) {
        return;
    }
    let Some(mut path) = walked[parent].path.clone() else {
        return; // a parent is always walked before its hops; nothing to extend otherwise
    };
    let (parent_costs, parent_distance) = (walked[parent].costs, walked[parent].distance);
    let distance = f64::from((graph.length)(graph.ids[parent], id)) + f64::from(parent_distance);
    let info = &mut walked[index];
    if info.path.is_some() && distance >= f64::from(info.distance) {
        return;
    }
    path.push(id);
    info.path = Some(path);
    // `fild dword`: the fare as an i32, then stored as an f32 (`fstp dword [ebp-4]`).
    let fare = fare as i32 as f32;
    let mut scale = 1.0f64;
    for (cost, parent_cost) in info.costs.iter_mut().zip(parent_costs) {
        let leg = f64::from((scale * f64::from(fare)) as f32).round_ties_even() as i32;
        *cost = parent_cost.wrapping_add(leg);
        scale = f64::from(scale as f32) - f64::from(FARE_TIER_STEP);
    }
    info.distance = distance as f32;
    for (j, &to) in graph.ids.iter().enumerate() {
        if let Some(next_fare) = (graph.hop)(id, to) {
            extend_route(graph, walked, j, index, next_fare);
        }
    }
}

/// The creature entries the route walk reads as Horde taxi mounts (`0x592755`..`0x59288f`).
const HORDE_TAXI_MOUNTS: [u32; 4] = [2224, 3574, 19917, 34709];

/// The creature entries it reads as Alliance taxi mounts.
const ALLIANCE_TAXI_MOUNTS: [u32; 5] = [3837, 541, 28360, 28361, 31315];

/// The route walk's team check: a player whose `FactionTemplate` group is 3 (player and Alliance)
/// never reaches a node whose two mount slots hold a Horde mount and no Alliance one, and a group
/// of 5 (player and Horde) the reverse. Any other group, or no player, reaches every node.
pub fn barred_for_team(player_group: Option<u32>, node: &TaxiNode) -> bool {
    let mounts = [node.mount_horde, node.mount_alliance];
    let horde = mounts.iter().any(|m| HORDE_TAXI_MOUNTS.contains(m));
    let alliance = mounts.iter().any(|m| ALLIANCE_TAXI_MOUNTS.contains(m));
    match player_group {
        Some(3) => horde && !alliance,
        Some(5) => alliance && !horde,
        _ => false,
    }
}

/// `TaxiNodeCost`'s fare: the price times `1 - discount`, both in f64 with nothing stored (`fsubr`,
/// `fmul st,st(1)`), the product stored as an f32 and rounded half to even (`fstp dword`,
/// `fistp dword`).
fn shown_fare(price: u32, discount: f64) -> u32 {
    let product = (f64::from(price) * (1.0 - discount)) as f32;
    f64::from(product).round_ties_even() as u32
}

/// What a listed node's fare and activate read, as the setup leaves it on its record: its id, the
/// direct `TaxiPath` hop's fare from the current node, the walked chain and its five tier fares.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedTaxiNode {
    pub id: u32,
    /// The direct hop's fare from the current node (`0x590b60`).
    pub direct: Option<u32>,
    /// The walked chain from the current node; `None` for a node the walk never reached.
    pub path: Option<Vec<u32>>,
    /// The walked chain's fare at each tier, 999999 unwalked (`0x5936a6`).
    pub costs: [i32; 5],
    /// The chain the activate flies: the direct hop, else the walked chain; empty unreached.
    pub chain: Vec<u32>,
    /// The raw fare, the direct hop's or the chain's tier-0 sum.
    pub cost: u32,
}

impl ResolvedTaxiNode {
    /// `TaxiNodeCost`'s fare (`0x591350`): the direct hop's less the discount, else the walked
    /// fare at the tier, 999999 for a node the walk never reached.
    pub fn fare(&self, fares: TaxiFares) -> i64 {
        match self.direct {
            Some(direct) => i64::from(shown_fare(direct, fares.discount)),
            None => i64::from(self.costs[fares.tier.min(4)]),
        }
    }
}

/// What the Lua `TaxiNodeCost`'s fare (`0x591350`) reads besides the route, known only once the
/// flight master and the player resolve: the flight master's price discount for the player, which
/// a direct hop's fare takes ([`shown_fare`]), and the fare tier a longer route's sum is read at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TaxiFares {
    pub discount: f64,
    /// `reaction - 3` for a reaction above Neutral, else 0: the flight master's reaction toward
    /// the player (`0x7251c0`), read as Neutral when its faction has no reputation slot
    /// (`0x718b30`): 0 to 4, Exalted's 4 (`0x591479`-`0x591491`).
    pub tier: usize,
}

impl TaxiFares {
    /// The tier for a reaction on the `0..=7` scale. The reference indexes its fare row by the raw
    /// reaction, so only a forced reaction above Exalted would read past the row's last tier;
    /// that one reads Exalted's here.
    pub fn tier_of(reaction: u8, has_reputation: bool) -> usize {
        let reaction = if has_reputation { reaction } else { 3 };
        usize::from(reaction.saturating_sub(3)).min(4)
    }
}

/// A chain's fare at `tier`, as the `int` `TaxiNodeCost` returns.
pub fn tier_fare(costs: &[i32; 5], tier: usize) -> u32 {
    u32::try_from(costs[tier.min(4)]).unwrap_or(0)
}

/// The message an `SMSG_ACTIVATETAXIREPLY` code shows: the reference's handler closes the map on 0,
/// shows the code's row of its message table through the error display for 1-12, and does nothing
/// from 13 up. The message row picks the surface, the yellow info line for seven of the twelve, and
/// the sound: `ERR_TAXINOTENOUGHMONEY` speaks line `0x36`.
pub fn taxi_error_key(code: u32) -> Option<&'static str> {
    Some(match code {
        taxi_reply::OK => return None,
        taxi_reply::UNSPECIFIED_SERVER_ERROR => "ERR_TAXIUNSPECIFIEDSERVERERROR", // 0xac
        taxi_reply::NO_SUCH_PATH => "ERR_TAXINOSUCHPATH",                         // 0xab
        taxi_reply::NOT_ENOUGH_MONEY => "ERR_TAXINOTENOUGHMONEY",                 // 0xad
        taxi_reply::TOO_FAR => "ERR_TAXITOOFARAWAY",                              // 0xae
        taxi_reply::NO_VENDOR_NEARBY => "ERR_TAXINOVENDORNEARBY",                 // 0xaf
        taxi_reply::NOT_VISITED => "ERR_TAXINOTVISITED",                          // 0xb0
        taxi_reply::BUSY => "ERR_TAXIPLAYERBUSY",                                 // 0xb1
        taxi_reply::ALREADY_MOUNTED => "ERR_TAXIPLAYERALREADYMOUNTED",            // 0xb2
        taxi_reply::SHAPESHIFTED => "ERR_TAXIPLAYERSHAPESHIFTED",                 // 0xb3
        taxi_reply::PLAYER_MOVING => "ERR_TAXIPLAYERMOVING",                      // 0xb4
        taxi_reply::SAME_NODE => "ERR_TAXISAMENODE",                              // 0xaa
        taxi_reply::NOT_STANDING => "ERR_TAXINOTSTANDING",                        // 0xb6
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{load_taxi_nodes, load_world_map_continent_catalog};

    /// A graph over `ids` whose hops are `(from, to, fare, length)` rows, with `barred` ids.
    fn walk(
        ids: &[u32],
        hops: &[(u32, u32, u32, f32)],
        barred: &[u32],
        current: u32,
    ) -> Vec<Walked> {
        let hop = |a: u32, b: u32| hops.iter().find(|h| (h.0, h.1) == (a, b)).map(|h| h.2);
        let length = |a: u32, b: u32| {
            hops.iter()
                .find(|h| (h.0, h.1) == (a, b))
                .map_or(NO_PATH_LENGTH, |h| h.3)
        };
        let barred = |id: u32| barred.contains(&id);
        walk_routes(
            &TaxiGraph {
                ids,
                hop: &hop,
                length: &length,
                barred: &barred,
            },
            current,
        )
    }

    /// The route walk keeps the shortest chain by path length, whatever its hop count or fare: the
    /// direct 1 to 4 hop is 150 long, 1 to 2 to 4 is 40 + 60, so 4 takes the detour, with its
    /// fare summed and its length kept.
    #[test]
    fn the_walk_keeps_the_shortest_chain_by_path_length() {
        let hops = [(1, 4, 10, 150.0), (1, 2, 5, 40.0), (2, 4, 20, 60.0)];
        let walked = walk(&[1, 2, 4], &hops, &[], 1);
        assert_eq!(
            walked[0].path,
            Some(vec![1]),
            "the current node is its own chain"
        );
        assert_eq!(walked[0].costs, [0; 5]);
        assert_eq!(walked[1].path, Some(vec![1, 2]));
        assert_eq!(walked[2].path, Some(vec![1, 2, 4]));
        assert_eq!(walked[2].costs[0], 25, "tier 0 is the raw sum");
        assert_eq!(walked[2].distance, 100.0);

        // A tie keeps the chain found first: the walk takes 1 to 2 (listed before 4) and reaches
        // 4 through it at 100 before the direct hop, also 100, is tried.
        let tied = [(1, 4, 10, 100.0), (1, 2, 5, 40.0), (2, 4, 20, 60.0)];
        assert_eq!(walk(&[1, 2, 4], &tied, &[], 1)[2].path, Some(vec![1, 2, 4]));
        // Listed the other way round, the direct hop is found first and kept.
        assert_eq!(walk(&[1, 4, 2], &tied, &[], 1)[1].path, Some(vec![1, 4]));
    }

    /// A node the walk bars is never reached, so nothing routes through it; one the walk has
    /// no hop into stays unwalked.
    #[test]
    fn a_barred_node_is_never_reached_nor_routed_through() {
        let hops = [(1, 4, 10, 150.0), (1, 2, 5, 40.0), (2, 4, 20, 60.0)];
        let walked = walk(&[1, 2, 4, 9], &hops, &[2], 1);
        assert_eq!(walked[1], UNWALKED, "2 is barred");
        assert_eq!(
            walked[2].path,
            Some(vec![1, 4]),
            "so 4 flies the direct hop"
        );
        assert_eq!(walked[3], UNWALKED, "no hop reaches 9");
    }

    /// Each fare tier scales every hop's fare, rounding each product half to even: Stormwind to
    /// Ironforge (50) to Thelsamar (110) is 160, 152, 144, 136 and 128 copper. Tier 1's 50 × 0.95 is
    /// 47.4999999627, stored as the f32 47.5 and rounded to 48.
    #[test]
    fn the_fare_tiers_round_each_hop_as_the_reference_does() {
        let hops = [(2, 6, 50, 1.0), (6, 8, 110, 1.0)];
        let walked = walk(&[2, 6, 8], &hops, &[], 2);
        assert_eq!(walked[1].costs, [50, 48, 45, 42, 40]);
        assert_eq!(walked[2].costs, [160, 152, 144, 136, 128]);
        assert_eq!(tier_fare(&walked[2].costs, 2), 144);
        // The smaller fares: 15 and 30, each tier's own rounding.
        let walked = walk(&[1, 2], &[(1, 2, 15, 1.0)], &[], 1);
        assert_eq!(walked[1].costs, [15, 14, 14, 13, 12]);
        let walked = walk(&[1, 2], &[(1, 2, 30, 1.0)], &[], 1);
        assert_eq!(walked[1].costs, [30, 28, 27, 26, 24]);
    }

    /// The tier is `reaction - 3` above Neutral, else 0, and Neutral's 0 for a flight master whose
    /// faction has no reputation slot.
    #[test]
    fn the_fare_tier_is_the_reaction_above_neutral() {
        assert_eq!(TaxiFares::tier_of(1, true), 0, "hostile");
        assert_eq!(TaxiFares::tier_of(3, true), 0, "neutral");
        assert_eq!(TaxiFares::tier_of(4, true), 1, "friendly");
        assert_eq!(TaxiFares::tier_of(5, true), 2, "honored");
        assert_eq!(TaxiFares::tier_of(6, true), 3, "revered");
        assert_eq!(TaxiFares::tier_of(7, true), 4, "exalted");
        assert_eq!(
            TaxiFares::tier_of(6, false),
            0,
            "no reputation slot reads Neutral"
        );
    }

    /// The walk's team check on the real mounts: Stormwind's Alliance gryphon (541) bars an
    /// Horde player only, a Horde wyvern (2224) an Alliance one, and a node with both bars no one.
    #[test]
    fn the_team_check_bars_the_other_teams_nodes_alone() {
        let node = |horde: u32, alliance: u32| TaxiNode {
            id: 1,
            map_id: 0,
            pos: [0.0; 3],
            name: String::new(),
            mount_horde: horde,
            mount_alliance: alliance,
        };
        let (alliance_only, horde_only, both) = (node(0, 541), node(2224, 0), node(2224, 541));
        for (group, barred) in [
            (Some(3), [false, true, false]),
            (Some(5), [true, false, false]),
            (Some(1), [false; 3]),
            (None, [false; 3]),
        ] {
            assert_eq!(
                [&alliance_only, &horde_only, &both].map(|n| barred_for_team(group, n)),
                barred,
                "group {group:?}"
            );
        }
    }

    /// The reference's rounding: `1 - discount` stays f64 and only the product is stored as f32, so
    /// a near-tie becomes an exact `.5` and rounds to even where the f64 shortcut rounds down.
    #[test]
    fn the_shown_fare_stores_only_the_product_as_f32() {
        let (d05, d10) = (f64::from(0.05f32), f64::from(0.1f32));
        let d15 = d10 + d05;
        // 0.1: 15 × 0.89999999850988388 = 13.4999999776, stored 13.5, to even 14; the f64
        // shortcut gives 13.
        assert_eq!(shown_fare(15, d10), 14);
        // 0.15: 30 × 0.84999999776482582 = 25.4999999329, stored 25.5, to even 26; and 110
        // (Stormwind to Sentinel Hill) = 93.4999997541, stored 93.5, to even 94.
        assert_eq!(shown_fare(30, d15), 26);
        assert_eq!(shown_fare(110, d15), 94);
        // 0.15 at 786437 stores 668471.4375, so 668471; repair's f32 multiplier gives 668472.
        assert_eq!(shown_fare(786_437, d15), 668_471);
        // 0.15 at 2097157 stores 1782583.5, to even 1782584; the discount narrowed to f32 first
        // (0.15000000596) would store 1782583.375, so 1782583.
        assert_eq!(shown_fare(2_097_157, d15), 1_782_584);
        // A plain case: 0.2 at 110 is 88, and no discount is the price.
        assert_eq!(shown_fare(110, d15 + d05), 88);
        assert_eq!(shown_fare(110, 0.0), 110);
    }

    /// A non-square rect, where cross-axis and same-axis denominators differ.
    #[test]
    fn projection_uses_cross_axis_denominators() {
        let cont = WorldMapContinent {
            map_id: 0,
            left_boundary: 0,
            right_boundary: 0,
            top_boundary: 0,
            bottom_boundary: 0,
            offset_x: 0.0,
            offset_y: 0.0,
            scale: 1.0,
            taxi_min: (0.0, 0.0),    // (Xmin, Ymin)
            taxi_max: (100.0, 50.0), // (Xmax, Ymax)
            world_map_id: 1,
        };
        // worldX 50, worldY 0: u = (50 - 0) / 100 = 0.5 and v = (50 - 0) / 50 = 1.0; same-axis
        // denominators would give the reverse.
        let (u, v) = project(&cont, 50.0, 0.0);
        assert!((u - 0.5).abs() < 1e-6, "u divides by the X-span (got {u})");
        assert!((v - 1.0).abs() < 1e-6, "v divides by the Y-span (got {v})");
    }

    /// Every node on maps 0 and 1 but id 3 (Programmer Isle, a debug row with no `TaxiPath` edge)
    /// projects inside the map, Ironforge above Stormwind and Menethil Harbor west of Lakeshire.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn real_taxi_projection_matches_geography() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let nodes = load_taxi_nodes(&mut chain).expect("load TaxiNodes");
        let continents = load_world_map_continent_catalog(&mut chain).expect("load WMC");

        for map_id in [0u32, 1u32] {
            let cont = continents.get(map_id).expect("continent row");
            for n in nodes.rows().filter(|n| n.map_id == map_id) {
                if n.id == 3 {
                    continue; // Programmer Isle
                }
                let (x, y) = project(cont, n.pos[0], n.pos[1]);
                assert!(
                    (0.02..=0.98).contains(&x) && (0.02..=0.98).contains(&y),
                    "{} (id {}, map {map_id}) projects out of bounds: ({x}, {y})",
                    n.name,
                    n.id
                );
            }
        }

        let ek = continents.get(0).expect("Eastern Kingdoms");
        let stormwind = nodes.get(2).expect("Stormwind");
        let ironforge = nodes.get(6).expect("Ironforge");
        let menethil = nodes.get(7).expect("Menethil Harbor");
        let lakeshire = nodes.get(5).expect("Lakeshire");
        assert_eq!(stormwind.name, "Stormwind, Elwynn");
        assert_eq!(ironforge.name, "Ironforge, Dun Morogh");
        assert_eq!(menethil.name, "Menethil Harbor, Wetlands");
        assert_eq!(lakeshire.name, "Lakeshire, Redridge");

        let (_, sw_y) = project(ek, stormwind.pos[0], stormwind.pos[1]);
        let (_, if_y) = project(ek, ironforge.pos[0], ironforge.pos[1]);
        assert!(
            if_y > sw_y,
            "Ironforge ({if_y}) should project above Stormwind ({sw_y}) — Dun Morogh is north"
        );

        let (men_x, _) = project(ek, menethil.pos[0], menethil.pos[1]);
        let (lake_x, _) = project(ek, lakeshire.pos[0], lakeshire.pos[1]);
        assert!(
            men_x < lake_x,
            "Menethil Harbor ({men_x}) should project west of Lakeshire ({lake_x}) — Wetlands is west"
        );
    }
}
