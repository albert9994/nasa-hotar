// Rule 14: Winter Rapeseed (Canola) phytosanitary break & shared Sclerotinia host control
// Agronomic basis: Rapeseed (Brassica napus) requires a 4-year break against Sclerotinia stem rot,
// Phoma blackleg, and clubroot (Plasmodiophora brassicae), and must not immediately precede or follow
// sunflower (both are primary Sclerotinia sclerotiorum white-mold hosts in European arable rotations).

fn crop_name(item) {
    if type_of(item) == "string" { item } else { item.crop }
}

fn apply(rot, farm, profile) {
    let n = rot.len();
    if n == 0 {
        return #{ exclude: false, delta: 0, reason: "" };
    }

    let rp_count = 0;
    let consecutive = false;
    let adjacent_sunflower = false;

    for i in 0..n {
        let c = crop_name(rot[i]);
        let next_c = crop_name(rot[(i + 1) % n]);
        if c == "rapeseed" {
            rp_count += 1;
            if n > 1 && next_c == "rapeseed" {
                consecutive = true;
            }
            if n > 1 && next_c == "sunflower" {
                adjacent_sunflower = true;
            }
        }
        if c == "sunflower" && n > 1 && next_c == "rapeseed" {
            adjacent_sunflower = true;
        }
    }

    if rp_count == 0 {
        return #{ exclude: false, delta: 0, reason: "" };
    }

    if consecutive || (n == 1 && rp_count == 1) {
        return #{
            exclude: true,
            delta: -25,
            code: "rapeseed_back_to_back",
            vars: #{  },
            reason: "Back-to-back rapeseed triggers severe Sclerotinia stem rot, Phoma blackleg, and clubroot buildup"
        };
    }

    if adjacent_sunflower {
        return #{
            exclude: false,
            delta: -10,
            code: "rapeseed_sunflower_adjacent",
            vars: #{  },
            reason: "Rapeseed and sunflower back-to-back share Sclerotinia white mold; separate them with at least one cereal crop"
        };
    }

    if rp_count * 3 > n {
        return #{
            exclude: false,
            delta: -10,
            code: "rapeseed_every_2",
            vars: #{  },
            reason: "Rapeseed every 2nd year builds up Sclerotinia and Phoma pressure (recommended break: 4 years)"
        };
    }

    if rp_count * 4 > n {
        return #{
            exclude: false,
            delta: -4,
            code: "rapeseed_every_3",
            vars: #{  },
            reason: "Rapeseed every 3rd year carries moderate Sclerotinia and Phoma carry-over risk; 4-year break is optimal"
        };
    }

    #{ exclude: false, delta: 0, reason: "" }
}
