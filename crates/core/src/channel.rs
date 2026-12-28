//! Picks the voice channel that belongs to a game server, by name similarity.

const DEFAULT: &str = "ACRE";

/// `wanted` is the channel name configured in the mission (may be empty),
/// `server` the game server's name. Returns the best channel's id.
pub fn find<I: Copy + Ord>(channels: &[(I, String)], wanted: &str, server: &str) -> Option<I> {
    let name = if wanted.is_empty() { server } else { wanted };
    let mut candidates: Vec<_> =
        channels.iter().filter(|(_, n)| n.contains(DEFAULT) || (!wanted.is_empty() && n == name)).collect();
    candidates.sort_by_key(|(id, _)| *id);

    let mut best = None;
    let (mut best_words, mut best_distance) = (0, 10);
    for (id, full) in candidates {
        if full == name {
            return Some(*id);
        }
        let clean = full.replace(DEFAULT, "");
        let words = common_words(&clean, name);
        if words > best_words {
            best_words = words;
            best = Some(*id);
            continue;
        }
        let distance = levenshtein(&clean, name);
        if distance <= best_distance {
            best_distance = distance;
            best = Some(*id);
        }
    }
    best.or_else(|| {
        if wanted.is_empty() {
            channels.iter().find(|(_, n)| n == DEFAULT).map(|(id, _)| *id)
        } else {
            find(channels, "", server)
        }
    })
}

fn common_words(a: &str, b: &str) -> usize {
    a.split_whitespace().map(|w| b.split_whitespace().filter(|v| *v == w).count()).sum()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let mut row: Vec<usize> = (0..=a.len()).collect();
    for (x, cb) in b.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = x + 1;
        for (y, ca) in a.iter().enumerate() {
            let next = (row[y + 1] + 1).min(row[y] + 1).min(diagonal + usize::from(*ca != cb));
            diagonal = std::mem::replace(&mut row[y + 1], next);
        }
    }
    row[a.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(names: &[&str], wanted: &str, server: &str) -> Option<usize> {
        let list: Vec<_> = names.iter().enumerate().map(|(i, n)| (i, n.to_string())).collect();
        find(&list, wanted, server)
    }

    #[test]
    fn chooses_like_the_plugin() {
        let names = ["Lobby", "ACRE", "ACRE Northwind Primary", "ACRE Training"];
        assert_eq!(pick(&names, "", "Northwind Primary Server"), Some(2));
        assert_eq!(pick(&names, "Lobby", "whatever"), Some(0));
        assert_eq!(pick(&names, "", "Completely unrelated server name"), Some(1));
        assert_eq!(pick(&["Lobby"], "", "Some server"), None);
        assert_eq!(pick(&names, "No such channel anywhere", "Training"), Some(3));
    }

    #[test]
    fn edit_distance() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("", "abc"), 3);
    }
}
