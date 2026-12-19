//! Code for resolving name grid lines and areas

use crate::{
    CheapCloneStr, GenericGridTemplateComponent, GenericRepetition as _, GridAreaAxis, GridAreaEnd, GridContainerStyle,
    GridPlacement, GridTemplateArea, Line, NonNamedGridPlacement, RepetitionCount, SubgridLineNameRepeat,
};
use core::{borrow::Borrow, cmp::Ordering, fmt::Debug};

use super::{GridLine, OriginZeroLine};
use crate::geometry::AbsoluteAxis;
// use alloc::fmt::format;
use crate::sys::{format, single_value_vec, Map, Vec};

/// Wrap an `AsRef<str>` type with a type which implements Hash by first
/// deferring to the underlying `&str`'s implementation of Hash.
#[derive(Debug, Clone)]
pub(crate) struct StrHasher<T: CheapCloneStr>(pub T);
impl<T: CheapCloneStr> PartialOrd for StrHasher<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T: CheapCloneStr> Ord for StrHasher<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.as_ref().cmp(other.0.as_ref())
    }
}
impl<T: CheapCloneStr> PartialEq for StrHasher<T> {
    fn eq(&self, other: &Self) -> bool {
        other.0.as_ref() == self.0.as_ref()
    }
}
impl<T: CheapCloneStr> Eq for StrHasher<T> {}
#[cfg(feature = "std")]
impl<T: CheapCloneStr> std::hash::Hash for StrHasher<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.as_ref().hash(state)
    }
}
impl<T: CheapCloneStr> Borrow<str> for StrHasher<T> {
    fn borrow(&self) -> &str {
        self.0.as_ref()
    }
}

/// Resolver that takes grid lines names and area names as input and can then be used to
/// resolve line names of grid placement properties into line numbers.
pub(crate) struct NamedLineResolver<S: CheapCloneStr> {
    /// Map of row line names to line numbers. Each line name may correspond to multiple lines
    /// so we store a `Vec`
    row_lines: Map<StrHasher<S>, Vec<u32>>,
    /// Map of column line names to line numbers. Each line name may correspond to multiple lines
    /// so we store a `Vec`
    column_lines: Map<StrHasher<S>, Vec<u32>>,
    /// Map of area names to area definitions (start and end lines numbers in each axis)
    areas: Map<StrHasher<S>, GridTemplateArea<S>>,
    /// Number of columns implied by grid area definitions
    area_column_count: u16,
    /// Number of rows implied by grid area definitions
    area_row_count: u16,
    /// The number of explicit columns in the grid. This is an *input* to the `NamedLineResolver` and is
    /// used when computing the fallback line when a non-existent named line is specified.
    explicit_column_count: u16,
    /// The number of explicit rows in the grid. This is an *input* to the `NamedLineResolver` and is
    /// used when computing the fallback line when a non-existent named line is specified.
    explicit_row_count: u16,
}

/// Keeps the names of the lines of an explicit grid of `track_count` tracks in `map`, then names the lines of the
/// edges of `areas`, `edges` giving the edges of an area in the axis of `map`
fn name_explicit_lines<S: CheapCloneStr>(
    map: &mut Map<StrHasher<S>, Vec<u32>>,
    track_count: u16,
    areas: &Map<StrHasher<S>, GridTemplateArea<S>>,
    edges: impl Fn(&GridTemplateArea<S>) -> (u16, u16),
) {
    map.retain(|_, lines| {
        lines.retain(|line| *line <= u32::from(track_count) + 1);
        !lines.is_empty()
    });
    for area in areas.values() {
        let (start, end) = edges(area);
        upsert_line_name_map(map, S::from(format!("{}-start", area.name.as_ref())), u32::from(start));
        upsert_line_name_map(map, S::from(format!("{}-end", area.name.as_ref())), u32::from(end));
    }
    for lines in map.values_mut() {
        lines.sort_unstable();
        lines.dedup();
    }
}

/// Utility function to create or update an entry in a line name map
fn upsert_line_name_map<S: CheapCloneStr>(map: &mut Map<StrHasher<S>, Vec<u32>>, key: S, value: u32) {
    map.entry(StrHasher(key)).and_modify(|lines| lines.push(value)).or_insert_with(|| single_value_vec(value));
}

/// Names the lines of the `repetitions` copies of the name sets of `repeat`, from the line after its first `insert_at`
/// other name sets, and returns the number of those lines
fn add_line_name_repeat<S: CheapCloneStr>(
    map: &mut Map<StrHasher<S>, Vec<u32>>,
    repeat: Option<&SubgridLineNameRepeat<S>>,
    repetitions: u16,
) -> u32 {
    let Some(repeat) = repeat else {
        return 0;
    };
    let sets = (0..repetitions).flat_map(|_| repeat.names.iter());
    let mut count = 0;
    for (line, names) in (repeat.insert_at as u32 + 1..).zip(sets) {
        for name in names {
            upsert_line_name_map(map, name.clone(), line);
        }
        count += 1;
    }
    count
}

/// The number of copies of the `repeat(auto-fill, ...)` of the line name list of the subgridded `axis` of `style` in a
/// span of `track_count` tracks: as many as fit in the lines that the other line name sets leave (CSS Grid 2 §9)
pub(crate) fn subgrid_line_name_repetitions(
    style: &impl GridContainerStyle,
    axis: AbsoluteAxis,
    track_count: u16,
) -> u16 {
    let Some(repeat) = style.grid_subgrid_line_name_repeats().get_abs(axis).filter(|repeat| !repeat.names.is_empty())
    else {
        return 0;
    };
    let other_sets = match axis {
        AbsoluteAxis::Horizontal => style.grid_template_column_names().map_or(0, |names| names.len()),
        AbsoluteAxis::Vertical => style.grid_template_row_names().map_or(0, |names| names.len()),
    };
    let free_lines = (usize::from(track_count) + 1).saturating_sub(other_sets);
    u16::try_from(free_lines / repeat.names.len()).unwrap_or(u16::MAX)
}

impl<S: CheapCloneStr> NamedLineResolver<S> {
    /// Create and initialise a new `NamedLineResolver`. The repetitions of an axis are those of the automatic
    /// `repeat()` of its tracks, or on a subgridded axis, of the `repeat(auto-fill, ...)` of its line name list.
    pub(crate) fn new(
        style: &impl GridContainerStyle<CustomIdent = S>,
        column_auto_repetitions: u16,
        row_auto_repetitions: u16,
    ) -> Self {
        let mut areas: Map<StrHasher<S>, GridTemplateArea<_>> = Map::new();
        let mut column_lines: Map<StrHasher<S>, Vec<u32>> = Map::new();
        let mut row_lines: Map<StrHasher<S>, Vec<u32>> = Map::new();

        // The size of the area template may be larger than the extents of the named areas
        // due to unnamed (`.`) cells, so it is taken from the style rather than being derived
        // from the areas themselves.
        let area_column_count = style.grid_template_area_column_count();
        let area_row_count = style.grid_template_area_row_count();
        if let Some(area_iter) = style.grid_template_areas() {
            for area in area_iter.into_iter() {
                // TODO: Investigate eliminating clones
                areas.insert(StrHasher(area.name.clone()), area.clone());
            }
        }

        // ---

        let column_repeat = style.grid_subgrid_line_name_repeats().width;
        let column_repeat_lines = add_line_name_repeat(&mut column_lines, column_repeat, column_auto_repetitions);
        let mut current_line = 0;
        if let Some(mut column_tracks) = style.grid_template_columns() {
            if let Some(column_line_names_iter) = style.grid_template_column_names() {
                for (index, line_names) in column_line_names_iter.enumerate() {
                    if column_repeat.is_some_and(|repeat| repeat.insert_at == index) {
                        current_line += column_repeat_lines;
                    }
                    current_line += 1;
                    for line_name in line_names.into_iter() {
                        column_lines
                            .entry(StrHasher(line_name.clone()))
                            .and_modify(|lines: &mut Vec<u32>| lines.push(current_line))
                            .or_insert_with(|| single_value_vec(current_line));
                    }

                    if let Some(GenericGridTemplateComponent::Repeat(repeat)) = column_tracks.next() {
                        let repeat_count = match repeat.count() {
                            RepetitionCount::Count(count) => count,
                            RepetitionCount::AutoFill | RepetitionCount::AutoFit => column_auto_repetitions,
                        };

                        for _ in 0..repeat_count {
                            for line_name_set in repeat.lines_names() {
                                for line_name in line_name_set {
                                    upsert_line_name_map(&mut column_lines, line_name.clone(), current_line);
                                }
                                current_line += 1;
                            }
                            // Last line name set collapses with following line name set
                            current_line -= 1;
                        }
                        // Last line name set collapses with following line name set
                        if repeat_count > 0 {
                            current_line -= 1;
                        }
                    }
                }
            }
        }
        // Sort and dedup lines for each column name
        for lines in column_lines.values_mut() {
            lines.sort_unstable();
            lines.dedup();
        }

        let row_repeat = style.grid_subgrid_line_name_repeats().height;
        let row_repeat_lines = add_line_name_repeat(&mut row_lines, row_repeat, row_auto_repetitions);
        let mut current_line = 0;
        if let Some(mut row_tracks) = style.grid_template_rows() {
            if let Some(row_line_names_iter) = style.grid_template_row_names() {
                for (index, line_names) in row_line_names_iter.enumerate() {
                    if row_repeat.is_some_and(|repeat| repeat.insert_at == index) {
                        current_line += row_repeat_lines;
                    }
                    current_line += 1;
                    for line_name in line_names.into_iter() {
                        row_lines
                            .entry(StrHasher(line_name.clone()))
                            .and_modify(|lines: &mut Vec<u32>| lines.push(current_line))
                            .or_insert_with(|| single_value_vec(current_line));
                    }

                    if let Some(GenericGridTemplateComponent::Repeat(repeat)) = row_tracks.next() {
                        let repeat_count = match repeat.count() {
                            RepetitionCount::Count(count) => count,
                            RepetitionCount::AutoFill | RepetitionCount::AutoFit => row_auto_repetitions,
                        };

                        for _ in 0..repeat_count {
                            for line_name_set in repeat.lines_names() {
                                for line_name in line_name_set {
                                    upsert_line_name_map(&mut row_lines, line_name.clone(), current_line);
                                }
                                current_line += 1;
                            }
                            // Last line name set collapses with following line name set
                            current_line -= 1;
                        }
                        // Last line name set collapses with following line name set
                        if repeat_count > 0 {
                            current_line -= 1;
                        }
                    }
                }
            }
        }
        // Sort and dedup lines for each row name
        for lines in row_lines.values_mut() {
            lines.sort_unstable();
            lines.dedup();
        }

        Self {
            area_column_count,
            area_row_count,
            explicit_column_count: 0, // Overwritten later
            explicit_row_count: 0,    // Overwritten later
            areas,
            row_lines,
            column_lines,
        }
    }

    /// Resolve named lines for both the `start` and `end` of a row-axis grid placement
    #[inline(always)]
    pub(crate) fn resolve_row_names(&self, line: &Line<GridPlacement<S>>) -> Line<NonNamedGridPlacement> {
        self.resolve_line_names(line, GridAreaAxis::Row)
    }

    /// Resolve named lines for both the `start` and `end` of a column-axis grid placement
    #[inline(always)]
    pub(crate) fn resolve_column_names(&self, line: &Line<GridPlacement<S>>) -> Line<NonNamedGridPlacement> {
        self.resolve_line_names(line, GridAreaAxis::Column)
    }

    /// Resolve named lines for both the `start` and `end` of a grid placement
    #[inline(always)]
    pub(crate) fn resolve_line_names(
        &self,
        line: &Line<GridPlacement<S>>,
        axis: GridAreaAxis,
    ) -> Line<NonNamedGridPlacement> {
        let start_holder;
        let start_line_resolved = if let GridPlacement::NamedLine(name, idx) = &line.start {
            start_holder =
                GridPlacement::Line(self.find_line_index(name, *idx as i32, axis, GridAreaEnd::Start, &|lines| lines));
            &start_holder
        } else {
            &line.start
        };

        let end_holder;
        let end_line_resolved = if let GridPlacement::NamedLine(name, idx) = &line.end {
            end_holder =
                GridPlacement::Line(self.find_line_index(name, *idx as i32, axis, GridAreaEnd::End, &|lines| lines));
            &end_holder
        } else {
            &line.end
        };

        // If both the *-start and *-end values of its grid-placement properties specify a line, its grid span is implicit.
        // If it has an explicit span value, its grid span is explicit.
        // Otherwise, its grid span is automatic:
        //   - if it is subgridded in that axis, its grid span is determined from its <line-name-list>;
        //   - otherwise its grid span is 1.
        //
        // <https://drafts.csswg.org/css-grid-2/#grid-span>
        match (&start_line_resolved, &end_line_resolved) {
            (GridPlacement::Line(start_line), GridPlacement::NamedSpan(name, idx)) => {
                let explicit_track_count = match axis {
                    GridAreaAxis::Row => self.explicit_row_count as i32,
                    GridAreaAxis::Column => self.explicit_column_count as i32,
                };
                let normalized_start_line = if start_line.as_i16() > 0 {
                    start_line.as_i16() as u32
                } else {
                    (explicit_track_count + 1 + start_line.as_i16() as i32).max(0) as u32
                };
                let end_line = self.find_line_index(name, *idx as i32, axis, GridAreaEnd::End, &|lines| {
                    let point = lines.partition_point(|line| *line <= normalized_start_line);
                    &lines[point..]
                });
                Line { start: NonNamedGridPlacement::Line(*start_line), end: NonNamedGridPlacement::Line(end_line) }
            }
            (GridPlacement::NamedSpan(name, idx), GridPlacement::Line(end_line)) => {
                let explicit_track_count = match axis {
                    GridAreaAxis::Row => self.explicit_row_count as i32,
                    GridAreaAxis::Column => self.explicit_column_count as i32,
                };
                let normalized_end_line = if end_line.as_i16() > 0 {
                    end_line.as_i16() as u32
                } else {
                    (explicit_track_count + 1 + end_line.as_i16() as i32).max(0) as u32
                };
                // A span at the start counts back from the end line, to the first line (CSS Grid 2 §8.3.1)
                let count = -i32::from((*idx).max(1));
                let start_line = self.find_line_index(name, count, axis, GridAreaEnd::Start, &|lines| {
                    let point = lines.partition_point(|line| *line < normalized_end_line);
                    &lines[..point]
                });
                Line { start: NonNamedGridPlacement::Line(start_line), end: NonNamedGridPlacement::Line(*end_line) }
            }
            (start, end) => Line {
                start: match start {
                    GridPlacement::Auto => NonNamedGridPlacement::Auto,
                    GridPlacement::Line(grid_line) => NonNamedGridPlacement::Line(*grid_line),
                    GridPlacement::Span(span) => NonNamedGridPlacement::Span(*span),
                    GridPlacement::NamedSpan(_, _) => NonNamedGridPlacement::Span(1),
                    _ => unreachable!(),
                },
                end: match end {
                    GridPlacement::Auto => NonNamedGridPlacement::Auto,
                    GridPlacement::Line(grid_line) => NonNamedGridPlacement::Line(*grid_line),
                    GridPlacement::Span(span) => NonNamedGridPlacement::Span(*span),
                    GridPlacement::NamedSpan(_, _) => NonNamedGridPlacement::Span(1),
                    _ => unreachable!(),
                },
            },
        }
    }

    /// Resolve the grid line for a named grid line or span
    fn find_line_index(
        &self,
        name: &S,
        idx: i32,
        axis: GridAreaAxis,
        end: GridAreaEnd,
        filter_lines: &dyn Fn(&[u32]) -> &[u32],
    ) -> GridLine {
        let name = name.as_ref();
        let explicit_track_count = match axis {
            GridAreaAxis::Row => self.explicit_row_count as i32,
            GridAreaAxis::Column => self.explicit_column_count as i32,
        };

        // The `idx`th line of `lines`, from the end when `idx` is negative. Without enough such lines, each implicit
        // line on the side of the explicit grid in the direction of the search has the name (CSS Grid 2 §8.3): the
        // count goes on past the last line when `idx` is positive, and before the first line when it is negative.
        fn get_line(lines: &[u32], explicit_track_count: i32, idx: i32) -> i16 {
            let abs_idx = idx.unsigned_abs() as usize;
            let line = if abs_idx <= lines.len() {
                if idx > 0 {
                    lines[abs_idx - 1] as i64
                } else {
                    lines[lines.len() - abs_idx] as i64
                }
            } else {
                let past_explicit_grid = explicit_track_count as i64 + 1 + (abs_idx - lines.len()) as i64;
                past_explicit_grid * idx.signum() as i64
            };
            line.clamp(i16::MIN as i64, i16::MAX as i64) as i16
        }

        // A `<custom-ident>` alone (an index of 0) first matches the edge of a named area: the first line named
        // `<custom-ident>-start` or `<custom-ident>-end`, else the first line of its name (CSS Grid 2 §8.3). With an
        // index, the lines of its name count first. A name that no line has names each implicit line on the side of
        // the search.
        let line_lookup = match axis {
            GridAreaAxis::Row => &self.row_lines,
            GridAreaAxis::Column => &self.column_lines,
        };
        let edge_name = match end {
            GridAreaEnd::Start => format!("{name}-start"),
            GridAreaEnd::End => format!("{name}-end"),
        };
        let (named, edge) = (line_lookup.get(name), line_lookup.get(&*edge_name));
        let (lines, idx) = if idx == 0 { (edge.or(named), 1) } else { (named.or(edge), idx) };
        GridLine::from(get_line(lines.map_or(&[][..], |lines| filter_lines(lines)), explicit_track_count, idx))
    }

    /// Adds `names`, the names of the lines of `axis` that a subgrid takes from its parent grid, from its first line
    /// (CSS Grid 2 §9)
    pub(crate) fn inherit_line_names(&mut self, axis: AbsoluteAxis, names: &[Vec<S>]) {
        let line_map = match axis {
            AbsoluteAxis::Horizontal => &mut self.column_lines,
            AbsoluteAxis::Vertical => &mut self.row_lines,
        };
        for (line, set) in (1..).zip(names) {
            for name in set {
                upsert_line_name_map(line_map, name.clone(), line);
            }
        }
        for lines in line_map.values_mut() {
            lines.sort_unstable();
            lines.dedup();
        }
    }

    /// The names of each line of `axis` from the start to the end of `lines` (origin-zero lines of the explicit grid).
    /// A named area that crosses an edge of the span names that edge with its `-start` or `-end` name (CSS Grid 2 §9).
    pub(crate) fn span_line_names(&self, axis: AbsoluteAxis, lines: Line<OriginZeroLine>) -> Vec<Vec<S>> {
        let line_map = match axis {
            AbsoluteAxis::Horizontal => &self.column_lines,
            AbsoluteAxis::Vertical => &self.row_lines,
        };
        let first = i32::from(lines.start.0) + 1;
        let last = i32::from(lines.end.0) + 1;
        let mut names: Vec<Vec<S>> = (first..=last).map(|_| Vec::new()).collect();
        let mut add = |line: i32, name: S| {
            if let Some(set) = usize::try_from(line - first).ok().and_then(|index| names.get_mut(index)) {
                if !set.contains(&name) {
                    set.push(name);
                }
            }
        };
        for (name, name_lines) in line_map.iter() {
            for &line in name_lines {
                add(line as i32, name.0.clone());
            }
            let Some(area) = name.0.as_ref().strip_suffix("-start") else {
                continue;
            };
            let end_name = format!("{area}-end");
            let Some(end_lines) = line_map.get(end_name.as_str()) else {
                continue;
            };
            for &start in name_lines {
                let Some(&end) = end_lines.iter().find(|&&end| end > start) else {
                    continue;
                };
                let (start, end) = (start as i32, end as i32);
                if start < first && end > first {
                    add(first, name.0.clone());
                }
                if end > last && start < last {
                    add(last, S::from(end_name.as_str()));
                }
            }
        }
        for set in &mut names {
            set.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
        }
        names
    }

    /// Get the number of columns defined by the grid areas
    pub(crate) fn area_column_count(&self) -> u16 {
        self.area_column_count
    }

    /// Get the number of rows defined by the grid areas
    pub(crate) fn area_row_count(&self) -> u16 {
        self.area_row_count
    }

    /// Set the number of columns in the explicit grid. The names that the line name list gives lines past its last
    /// line are ignored: the list of a subgrid can name more lines than its span holds (CSS Grid 2 §9). The named
    /// areas name the lines of their edges, past it too: placement clamps those lines to the grid of a subgrid.
    pub(crate) fn set_explicit_column_count(&mut self, count: u16) {
        self.explicit_column_count = count;
        name_explicit_lines(&mut self.column_lines, count, &self.areas, |area| (area.column_start, area.column_end));
    }

    /// Set the number of rows in the explicit grid, with the names of its lines (`set_explicit_column_count`).
    pub(crate) fn set_explicit_row_count(&mut self, count: u16) {
        self.explicit_row_count = count;
        name_explicit_lines(&mut self.row_lines, count, &self.areas, |area| (area.row_start, area.row_end));
    }
}

impl<S: CheapCloneStr> Debug for NamedLineResolver<S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        writeln!(f, "Grid Areas:")?;
        for area in self.areas.values() {
            writeln!(
                f,
                "{}: row:{}/{} col: {}/{}",
                area.name.as_ref(),
                area.row_start,
                area.row_end,
                area.column_start,
                area.column_end
            )?;
        }

        writeln!(f, "Grid Rows:")?;
        for (name, lines) in self.row_lines.iter() {
            write!(f, "{}: ", name.0.as_ref())?;
            for line in lines {
                write!(f, "{line}  ")?;
            }
            writeln!(f)?;
        }

        writeln!(f, "Grid Columns:")?;
        for (name, lines) in self.column_lines.iter() {
            write!(f, "{}: ", name.0.as_ref())?;
            for line in lines {
                write!(f, "{line}  ")?;
            }
            writeln!(f)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Size;
    use crate::style::GenericGridPlacement;
    use crate::sys::DefaultCheapStr;
    use crate::GridTemplateAreas;
    use crate::Style;

    fn resolver(explicit_track_count: u16) -> NamedLineResolver<DefaultCheapStr> {
        let mut resolver = NamedLineResolver::new(&Style::DEFAULT, 0, 0);
        resolver.set_explicit_column_count(explicit_track_count);
        resolver
    }

    fn resolved_start_line(
        resolver: &NamedLineResolver<DefaultCheapStr>,
        placement: GridPlacement<DefaultCheapStr>,
    ) -> i16 {
        let resolved = resolver.resolve_column_names(&Line { start: placement, end: GridPlacement::Auto });
        match resolved.start {
            GenericGridPlacement::Line(line) => line.as_i16(),
            _ => panic!("expected a resolved line"),
        }
    }

    #[test]
    fn extreme_missing_named_line_indices_do_not_overflow() {
        let resolver = resolver(10_000);
        assert_eq!(
            resolved_start_line(&resolver, GridPlacement::NamedLine(DefaultCheapStr::from("missing"), i16::MAX)),
            i16::MAX
        );
        // A negative index counts the implicit lines before the explicit grid (CSS Grid 2 §8.3): past the limit
        assert_eq!(
            resolved_start_line(&resolver, GridPlacement::NamedLine(DefaultCheapStr::from("missing"), i16::MIN)),
            i16::MIN
        );
    }

    #[test]
    fn a_name_alone_matches_the_edges_of_its_area_before_the_lines_of_its_name() {
        let names = |names: &[&str]| -> Vec<DefaultCheapStr> { names.iter().map(|&name| name.into()).collect() };
        let style = Style::<DefaultCheapStr> {
            grid_template_column_names: vec![
                names(&["a-start"]),
                names(&[]),
                names(&["a"]),
                names(&["a-end"]),
                names(&[]),
            ],
            ..Style::DEFAULT
        };
        let mut resolver = NamedLineResolver::new(&style, 0, 0);
        resolver.set_explicit_column_count(4);
        let a = |index| GridPlacement::NamedLine(DefaultCheapStr::from("a"), index);
        let resolved = resolver.resolve_column_names(&Line { start: a(0), end: a(0) });
        let line = |placement: NonNamedGridPlacement| match placement {
            GenericGridPlacement::Line(line) => line.as_i16(),
            _ => panic!("expected a resolved line"),
        };

        assert_eq!((line(resolved.start), line(resolved.end)), (1, 4));
        assert_eq!(resolved_start_line(&resolver, a(1)), 3);
    }

    #[test]
    fn a_named_span_at_the_start_counts_back_from_the_end_line() {
        let names = |names: &[&str]| -> Vec<DefaultCheapStr> { names.iter().map(|&name| name.into()).collect() };
        let style = Style::<DefaultCheapStr> {
            grid_template_column_names: vec![names(&[]), names(&["b"]), names(&[]), names(&["b"]), names(&[])],
            ..Style::DEFAULT
        };
        let mut resolver = NamedLineResolver::new(&style, 0, 0);
        resolver.set_explicit_column_count(4);
        let start = |count| {
            let resolved = resolver.resolve_column_names(&Line {
                start: GridPlacement::NamedSpan(DefaultCheapStr::from("b"), count),
                end: GridPlacement::Line(GridLine::from(5)),
            });
            match resolved.start {
                GenericGridPlacement::Line(line) => line.as_i16(),
                _ => panic!("expected a resolved line"),
            }
        };

        assert_eq!(start(1), 4);
        assert_eq!(start(2), 2);
        // The third line named `b` is the implicit line before line 1: line -6, with line -1 the last line
        assert_eq!(start(3), -6);
    }

    #[test]
    fn the_line_name_repeat_of_a_subgrid_fills_the_lines_that_its_other_names_leave() {
        let names = |names: &[&str]| -> Vec<DefaultCheapStr> { names.iter().map(|&name| name.into()).collect() };
        let style = Style::<DefaultCheapStr> {
            grid_subgridded_axes: Size { width: true, height: false },
            grid_template_column_names: vec![names(&["a"]), names(&["z"])],
            grid_subgrid_line_name_repeats: Size {
                width: Some(SubgridLineNameRepeat { names: vec![names(&["x"]), names(&["y"])], insert_at: 1 }),
                height: None,
            },
            ..Style::DEFAULT
        };
        // A span of 5 tracks has 6 lines: `a` and `z` leave 4, which hold 2 copies of `[x] [y]`
        let repetitions = subgrid_line_name_repetitions(&style, AbsoluteAxis::Horizontal, 5);
        let mut resolver = NamedLineResolver::new(&style, repetitions, 0);
        resolver.set_explicit_column_count(5);
        let line = |name: &str, nth| {
            let resolved = resolver.resolve_column_names(&Line {
                start: GridPlacement::NamedLine(DefaultCheapStr::from(name), nth),
                end: GridPlacement::Auto,
            });
            match resolved.start {
                GenericGridPlacement::Line(line) => line.as_i16(),
                _ => panic!("expected a resolved line"),
            }
        };

        assert_eq!(repetitions, 2);
        let lines = [line("a", 1), line("x", 1), line("y", 1), line("x", 2), line("y", 2), line("z", 1)];
        assert_eq!(lines, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn the_names_of_lines_past_the_explicit_grid_are_ignored() {
        let names = |names: &[&str]| -> Vec<DefaultCheapStr> { names.iter().map(|&name| name.into()).collect() };
        let style = Style::<DefaultCheapStr> {
            grid_subgridded_axes: Size { width: true, height: false },
            grid_template_column_names: vec![names(&[]), names(&[]), names(&[]), names(&["x"])],
            ..Style::DEFAULT
        };
        // A span of 2 tracks has 3 lines: the fourth name set names no line, thus no line is named `x` and the last
        // `x` is an implicit line before the explicit grid (CSS Grid 2 §8.3, §9)
        let mut resolver = NamedLineResolver::new(&style, 0, 0);
        resolver.set_explicit_column_count(2);
        let resolved = resolver.resolve_column_names(&Line {
            start: GridPlacement::NamedLine(DefaultCheapStr::from("x"), -1),
            end: GridPlacement::Auto,
        });
        match resolved.start {
            GenericGridPlacement::Line(line) => assert!(line.as_i16() < 0, "line {}", line.as_i16()),
            _ => panic!("expected a resolved line"),
        }
    }

    #[test]
    fn large_named_span_does_not_wrap_negative() {
        let resolver = resolver(10_000);
        let resolved = resolver.resolve_column_names(&Line {
            start: GridPlacement::Line(GridLine::from(1)),
            end: GridPlacement::NamedSpan(DefaultCheapStr::from("missing"), u16::MAX),
        });
        match resolved.end {
            GenericGridPlacement::Line(line) => assert_eq!(line.as_i16(), i16::MAX),
            _ => panic!("expected a resolved line"),
        }
    }

    #[test]
    fn area_lines_saturate_when_converted_to_grid_lines() {
        let style = Style {
            grid_template_areas: Some(GridTemplateAreas {
                areas: vec![GridTemplateArea {
                    name: DefaultCheapStr::from("area"),
                    row_start: 1,
                    row_end: 2,
                    column_start: u16::MAX,
                    column_end: u16::MAX,
                }],
                row_count: 1,
                column_count: u16::MAX,
            }),
            ..Style::DEFAULT
        };
        let mut resolver = NamedLineResolver::new(&style, 0, 0);
        resolver.set_explicit_column_count(u16::MAX);
        assert_eq!(
            resolved_start_line(&resolver, GridPlacement::NamedLine(DefaultCheapStr::from("area-start"), 1)),
            i16::MAX
        );
    }
}
