use rusqlite::{Connection, OptionalExtension as _, params};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LoudnessKey {
    pub chart_sha256: [u8; 32],
    pub loader_version: u32,
    pub sounds: [u8; 32],
    pub mixer_version: u32,
    pub analysis_version: u32,
    pub rate: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessRow {
    pub integrated: Option<f64>,
    pub true_peak: f64,
    pub over_range: bool,
}

pub fn get(conn: &Connection, key: &LoudnessKey) -> rusqlite::Result<Option<LoudnessRow>> {
    conn.query_row(
        "SELECT integrated, true_peak, over_range FROM loudness
         WHERE chart_sha256 = ?1 AND loader_version = ?2 AND sounds = ?3
           AND mixer_version = ?4 AND analysis_version = ?5 AND rate = ?6",
        params![
            key.chart_sha256,
            i64::from(key.loader_version),
            key.sounds,
            i64::from(key.mixer_version),
            i64::from(key.analysis_version),
            i64::from(key.rate),
        ],
        |r| {
            Ok(LoudnessRow {
                integrated: r.get(0)?,
                true_peak: r.get(1)?,
                over_range: r.get(2)?,
            })
        },
    )
    .optional()
}

pub fn put(conn: &mut Connection, key: &LoudnessKey, row: &LoudnessRow) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO loudness
             (chart_sha256, loader_version, sounds, mixer_version,
              analysis_version, rate, integrated, true_peak, over_range)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            key.chart_sha256,
            i64::from(key.loader_version),
            key.sounds,
            i64::from(key.mixer_version),
            i64::from(key.analysis_version),
            i64::from(key.rate),
            row.integrated,
            row.true_peak,
            row.over_range,
        ],
    )?;
    tx.execute(
        "DELETE FROM loudness WHERE mixer_version <> ?1 OR analysis_version <> ?2",
        params![
            i64::from(key.mixer_version),
            i64::from(key.analysis_version)
        ],
    )?;
    tx.commit()
}
