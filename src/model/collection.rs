//! 播放器下方横向合集栏使用的通用视图（B 站 ugc_season / 抖音合集共用）。

use super::film::Film;
use super::plugin::SourceId;

#[derive(Clone, Debug)]
pub struct CollectionView {
    pub source: SourceId,
    pub title: String,
    pub films: Vec<Film>,
}

impl PartialEq for CollectionView {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.title == other.title
            && self.films.len() == other.films.len()
            && self
                .films
                .iter()
                .zip(other.films.iter())
                .all(|(left, right)| left.id == right.id)
    }
}
