use bms_model::{HeaderValue, JudgmentHeader, JudgmentHeaderName};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeRank {
    Rank(i32),
    DefExRankMilli(i64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadHeaders {
    pub rank: Option<JudgeRank>,
    pub total_milli: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderPolicy {
    Decimals,
    DefExRankFirst,
}

fn milli(v: i128) -> Option<i64> {
    i64::try_from(v.div_euclid(HeaderValue::ONE / 1_000)).ok()
}

fn int32(value: HeaderValue) -> Option<i32> {
    match value {
        HeaderValue::Integer(v) => i32::try_from(v / HeaderValue::ONE).ok(),
        HeaderValue::Decimal(_) | HeaderValue::NotANumber => None,
    }
}

impl HeaderPolicy {
    #[must_use]
    pub fn read(&self, headers: &[JudgmentHeader]) -> ReadHeaders {
        let mut read = ReadHeaders::default();
        let mut defexrank = None;
        for &JudgmentHeader { name, value } in headers {
            match (self, name) {
                (Self::Decimals, JudgmentHeaderName::Rank) => {
                    if let Some(r) = int32(value) {
                        read.rank = Some(JudgeRank::Rank(r));
                    }
                }
                (Self::Decimals, JudgmentHeaderName::DefExRank) => {
                    if let Some(m) = value.number().and_then(milli).filter(|&m| m >= 1_000) {
                        read.rank = Some(JudgeRank::DefExRankMilli(m));
                    }
                }
                (Self::Decimals, JudgmentHeaderName::Total) => {
                    if let Some(m) = value.number().filter(|&v| v >= 0).and_then(milli) {
                        read.total_milli = Some(m);
                    }
                }
                (Self::DefExRankFirst, JudgmentHeaderName::Rank) => {
                    if let Some(r) = int32(value).filter(|r| (0..5).contains(r)) {
                        read.rank = Some(JudgeRank::Rank(r));
                    }
                }
                (Self::DefExRankFirst, JudgmentHeaderName::DefExRank) => {
                    if let Some(m) = value.number().and_then(milli).filter(|&m| m > 0) {
                        defexrank = Some(JudgeRank::DefExRankMilli(m));
                    }
                }
                (Self::DefExRankFirst, JudgmentHeaderName::Total) => {
                    if let Some(m) = value.number().filter(|&v| v > 0).and_then(milli) {
                        read.total_milli = Some(m);
                    }
                }
            }
        }
        if *self == Self::Decimals {
            read.total_milli = read.total_milli.filter(|&t| t > 0);
        }
        read.rank = defexrank.or(read.rank);
        read
    }

    #[must_use]
    pub fn total_header(&self, headers: &[JudgmentHeader]) -> Option<HeaderValue> {
        let accepts = |v: i128| match self {
            Self::Decimals => v >= 0,
            Self::DefExRankFirst => v > 0,
        };
        let total = headers
            .iter()
            .rfind(|h| h.name == JudgmentHeaderName::Total && h.value.number().is_some_and(accepts))
            .map(|h| h.value);
        match self {
            Self::Decimals => total.filter(|v| v.number().and_then(milli).is_some_and(|m| m > 0)),
            Self::DefExRankFirst => total,
        }
    }
}

#[cfg(test)]
mod tests {
    use bms_model::HeaderValue::{self, Decimal, Integer, NotANumber};
    use bms_model::JudgmentHeader;
    use bms_model::JudgmentHeaderName::{self, DefExRank, Rank, Total};

    use super::HeaderPolicy::{Decimals, DefExRankFirst};
    use super::{JudgeRank, ReadHeaders};

    const ONE: i128 = HeaderValue::ONE;

    fn read(
        policy: super::HeaderPolicy,
        headers: &[(JudgmentHeaderName, HeaderValue)],
    ) -> ReadHeaders {
        let headers: Vec<_> = headers
            .iter()
            .map(|&(name, value)| JudgmentHeader { name, value })
            .collect();
        policy.read(&headers)
    }

    fn rank(
        policy: super::HeaderPolicy,
        headers: &[(JudgmentHeaderName, HeaderValue)],
    ) -> Option<JudgeRank> {
        read(policy, headers).rank
    }

    fn total(
        policy: super::HeaderPolicy,
        headers: &[(JudgmentHeaderName, HeaderValue)],
    ) -> Option<i64> {
        read(policy, headers).total_milli
    }

    #[test]
    fn decimals_read_as_loader_version_6_did() {
        let r3 = (Rank, HeaderValue::integer(3));
        for (headers, expected) in [
            (vec![r3], Some(JudgeRank::Rank(3))),
            (
                vec![(Rank, HeaderValue::integer(7))],
                Some(JudgeRank::Rank(7)),
            ),
            (
                vec![(Rank, HeaderValue::integer(-1))],
                Some(JudgeRank::Rank(-1)),
            ),
            (vec![r3, (Rank, Decimal(2 * ONE))], Some(JudgeRank::Rank(3))),
            (
                vec![r3, (Rank, Integer(i128::from(i32::MAX) * ONE + ONE))],
                Some(JudgeRank::Rank(3)),
            ),
            (vec![r3, (Rank, NotANumber)], Some(JudgeRank::Rank(3))),
            (vec![r3, (DefExRank, Integer(0))], Some(JudgeRank::Rank(3))),
            (
                vec![r3, (DefExRank, HeaderValue::decimal_milli(999))],
                Some(JudgeRank::Rank(3)),
            ),
            (
                vec![r3, (DefExRank, Decimal(ONE - 1))],
                Some(JudgeRank::Rank(3)),
            ),
            (
                vec![r3, (DefExRank, HeaderValue::integer(-2))],
                Some(JudgeRank::Rank(3)),
            ),
            (vec![r3, (DefExRank, NotANumber)], Some(JudgeRank::Rank(3))),
            (
                vec![(DefExRank, Integer(0)), (Rank, HeaderValue::integer(2))],
                Some(JudgeRank::Rank(2)),
            ),
            (vec![(DefExRank, Integer(0))], None),
            (
                vec![
                    (DefExRank, HeaderValue::integer(120)),
                    (DefExRank, Integer(0)),
                    (DefExRank, HeaderValue::decimal_milli(500)),
                ],
                Some(JudgeRank::DefExRankMilli(120_000)),
            ),
            (
                vec![r3, (DefExRank, HeaderValue::integer(1))],
                Some(JudgeRank::DefExRankMilli(1_000)),
            ),
            (
                vec![(DefExRank, Decimal(100 * ONE + ONE / 2_000_000))],
                Some(JudgeRank::DefExRankMilli(100_000)),
            ),
            (
                vec![(DefExRank, HeaderValue::decimal_milli(120_000))],
                Some(JudgeRank::DefExRankMilli(120_000)),
            ),
            (
                vec![(DefExRank, HeaderValue::decimal_milli(120_500))],
                Some(JudgeRank::DefExRankMilli(120_500)),
            ),
        ] {
            assert_eq!(rank(Decimals, &headers), expected, "{headers:?}");
        }
        for (headers, expected) in [
            (
                vec![(
                    Total,
                    Decimal(312 * ONE + 345_678_900 * ONE / 1_000_000_000),
                )],
                Some(312_345),
            ),
            (vec![(Total, HeaderValue::integer(250))], Some(250_000)),
            (
                vec![(Total, HeaderValue::integer(200)), (Total, Integer(0))],
                None,
            ),
            (
                vec![
                    (Total, HeaderValue::integer(200)),
                    (Total, Decimal(ONE / 10_000)),
                ],
                None,
            ),
            (
                vec![
                    (Total, HeaderValue::integer(200)),
                    (Total, HeaderValue::integer(-5)),
                ],
                Some(200_000),
            ),
            (
                vec![(Total, HeaderValue::integer(200)), (Total, NotANumber)],
                Some(200_000),
            ),
            (vec![], None),
        ] {
            assert_eq!(total(Decimals, &headers), expected, "{headers:?}");
        }
    }

    #[test]
    fn defexrank_first_reads_the_reference_decoder_rules() {
        let r3 = (Rank, HeaderValue::integer(3));
        for (headers, expected) in [
            (vec![r3], Some(JudgeRank::Rank(3))),
            (
                vec![(Rank, HeaderValue::integer(4))],
                Some(JudgeRank::Rank(4)),
            ),
            (vec![(Rank, Integer(0))], Some(JudgeRank::Rank(0))),
            (
                vec![r3, (Rank, HeaderValue::integer(5))],
                Some(JudgeRank::Rank(3)),
            ),
            (
                vec![r3, (Rank, HeaderValue::integer(-1))],
                Some(JudgeRank::Rank(3)),
            ),
            (vec![r3, (Rank, Decimal(2 * ONE))], Some(JudgeRank::Rank(3))),
            (vec![(Rank, HeaderValue::integer(7))], None),
            (
                vec![r3, (DefExRank, HeaderValue::integer(120))],
                Some(JudgeRank::DefExRankMilli(120_000)),
            ),
            (
                vec![r3, (DefExRank, HeaderValue::decimal_milli(120_000))],
                Some(JudgeRank::DefExRankMilli(120_000)),
            ),
            (
                vec![r3, (DefExRank, HeaderValue::decimal_milli(120_500))],
                Some(JudgeRank::DefExRankMilli(120_500)),
            ),
            (
                vec![r3, (DefExRank, HeaderValue::decimal_milli(500))],
                Some(JudgeRank::DefExRankMilli(500)),
            ),
            (
                vec![(DefExRank, Integer(i128::from(i32::MAX) * ONE + ONE))],
                Some(JudgeRank::DefExRankMilli((i64::from(i32::MAX) + 1) * 1_000)),
            ),
            (vec![r3, (DefExRank, Integer(0))], Some(JudgeRank::Rank(3))),
            (
                vec![r3, (DefExRank, HeaderValue::integer(-2))],
                Some(JudgeRank::Rank(3)),
            ),
            (
                vec![r3, (DefExRank, Decimal(ONE / 2_000))],
                Some(JudgeRank::Rank(3)),
            ),
            (vec![r3, (DefExRank, NotANumber)], Some(JudgeRank::Rank(3))),
            (
                vec![
                    (DefExRank, HeaderValue::integer(90)),
                    (DefExRank, Integer(0)),
                ],
                Some(JudgeRank::DefExRankMilli(90_000)),
            ),
            (
                vec![(DefExRank, HeaderValue::integer(90)), r3],
                Some(JudgeRank::DefExRankMilli(90_000)),
            ),
            (
                vec![
                    (DefExRank, HeaderValue::integer(90)),
                    r3,
                    (DefExRank, HeaderValue::integer(110)),
                    (Rank, HeaderValue::integer(1)),
                ],
                Some(JudgeRank::DefExRankMilli(110_000)),
            ),
        ] {
            assert_eq!(rank(DefExRankFirst, &headers), expected, "{headers:?}");
        }
        let t200 = (Total, HeaderValue::integer(200));
        for (headers, expected) in [
            (vec![t200], Some(200_000)),
            (
                vec![(Total, HeaderValue::decimal_milli(312_345))],
                Some(312_345),
            ),
            (vec![t200, (Total, Integer(0))], Some(200_000)),
            (vec![t200, (Total, HeaderValue::integer(-5))], Some(200_000)),
            (vec![t200, (Total, NotANumber)], Some(200_000)),
            (vec![(Total, Integer(0))], None),
            (vec![t200, (Total, Decimal(1))], Some(0)),
        ] {
            assert_eq!(total(DefExRankFirst, &headers), expected, "{headers:?}");
        }
    }

    #[test]
    fn total_header_is_the_exact_declaration_that_counts() {
        let precise = (Total, Decimal(1_111_115 * (ONE / 10_000)));
        assert_eq!(
            DefExRankFirst.total_header(&[JudgmentHeader {
                name: precise.0,
                value: precise.1
            }]),
            Some(precise.1)
        );
        assert_eq!(total(DefExRankFirst, &[precise]), Some(111_111));
        let t200 = (Total, HeaderValue::integer(200));
        for headers in [
            vec![t200],
            vec![precise],
            vec![t200, precise],
            vec![precise, t200],
            vec![t200, (Total, Integer(0))],
            vec![t200, (Total, HeaderValue::integer(-5))],
            vec![t200, (Total, NotANumber)],
            vec![(Total, Integer(0))],
            vec![t200, (Total, Decimal(1))],
            vec![(Total, Decimal(1))],
            vec![(Rank, HeaderValue::integer(2))],
            vec![],
        ] {
            let declared: Vec<_> = headers
                .iter()
                .map(|&(name, value)| JudgmentHeader { name, value })
                .collect();
            for policy in [Decimals, DefExRankFirst] {
                let floored = policy
                    .total_header(&declared)
                    .and_then(HeaderValue::number)
                    .map(|v| i64::try_from(v.div_euclid(ONE / 1_000)).unwrap());
                assert_eq!(floored, total(policy, &headers), "{policy:?} {headers:?}");
            }
        }
    }
}
