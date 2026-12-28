//! `name:param,param,` messages, with C-style lenient number parsing.

pub struct Message<'a> {
    pub name: &'a str,
    params: Vec<&'a str>,
}

impl<'a> Message<'a> {
    pub fn parse(text: &'a str) -> Option<Self> {
        let text = text.split('\0').next().unwrap_or("");
        let (name, rest) = text.split_once(':')?;
        if name.len() < 2 {
            return None;
        }
        let mut params: Vec<&str> = if rest.is_empty() { vec![] } else { rest.split(',').collect() };
        // A trailing comma terminates the last parameter rather than starting one.
        if params.last() == Some(&"") {
            params.pop();
        }
        Some(Self { name, params })
    }

    pub fn len(&self) -> usize {
        self.params.len()
    }

    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }

    pub fn str(&self, i: usize) -> &'a str {
        self.params.get(i).copied().unwrap_or("")
    }

    pub fn int(&self, i: usize) -> i32 {
        atoi(self.str(i))
    }

    pub fn float(&self, i: usize) -> f32 {
        atof(self.str(i))
    }

    pub fn id(&self, i: usize) -> Option<u16> {
        self.params.get(i).and_then(|_| u16::try_from(self.int(i)).ok())
    }
}

pub fn atoi(s: &str) -> i32 {
    let s = s.trim_start();
    let end = s
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+'))))
        .map_or(s.len(), |(i, _)| i);
    s[..end].parse::<i64>().unwrap_or(0).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

pub fn atof(s: &str) -> f32 {
    let s = s.trim_start();
    let b = s.as_bytes();
    let digits = |mut i: usize| {
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        i
    };
    let sign = usize::from(matches!(b.first(), Some(b'-' | b'+')));
    let mut end = digits(sign);
    if b.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let start = end + 1 + usize::from(matches!(b.get(end + 1), Some(b'-' | b'+')));
        let stop = digits(start);
        if stop > start {
            end = stop;
        }
    }
    s[..end].parse::<f64>().map_or(0.0, |v| v as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_parse_like_c() {
        assert_eq!(atoi("12abc"), 12);
        assert_eq!(atoi("-3"), -3);
        assert_eq!(atoi("true"), 0);
        assert_eq!(atoi(""), 0);
        assert_eq!(atof("1.5e-005"), 1.5e-5);
        assert_eq!(atof("-0.25,"), -0.25);
        assert_eq!(atof("3e"), 3.0);
        assert_eq!(atof("nan"), 0.0);
    }

    #[test]
    fn messages_split() {
        let m = Message::parse("getClientID:2:15,7656,\0junk").unwrap();
        assert_eq!((m.name, m.str(0), m.str(1), m.len()), ("getClientID", "2:15", "7656", 2));
        assert_eq!(Message::parse("getPluginVersion:,").unwrap().str(0), "");
        assert!(Message::parse("no colon").is_none());
        assert_eq!(Message::parse("ping:").unwrap().len(), 0);
        let m = Message::parse("a1:x,,y,").unwrap();
        assert_eq!((m.str(1), m.str(2)), ("", "y"));
    }
}
