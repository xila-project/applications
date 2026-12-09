//! The rules of Serpent: grid, movement, collision, growth and food placement.
//!
//! The module has no allocation and no dependency on the interface. All state
//! lives in fixed-size arrays inside [`Game`]. The random generator is
//! deterministic: the same seed and the same turns always give the same game.

/// Number of cells in one row.
pub const WIDTH: usize = 32;
/// Number of cells in one column.
pub const HEIGHT: usize = 20;
/// Number of cells of the grid.
pub const CELLS: usize = WIDTH * HEIGHT;

/// Maximum number of segments of the line.
///
/// The interface draws each segment as one LVGL object, and each object uses
/// host heap. The line stops growing at this length. Eating food still
/// increases the score. The value must stay below [`CELLS`], so that a free
/// cell for food always exists.
pub const MAXIMUM_LENGTH: usize = 64;

/// Number of segments at the start of a game.
pub const INITIAL_LENGTH: usize = 3;

/// Number of turns that [`Game::turn`] keeps until the next step.
const PENDING_TURNS: usize = 2;

const _: () = assert!(INITIAL_LENGTH < MAXIMUM_LENGTH && MAXIMUM_LENGTH < CELLS);
const _: () = assert!(WIDTH <= 256 && HEIGHT <= 256);
// The food search reads the occupancy bits as whole bytes.
const _: () = assert!(CELLS.is_multiple_of(8));

/// Tick period, in milliseconds, at score 0.
pub const SLOWEST_TICK_MILLISECONDS: u32 = 200;
/// Tick period, in milliseconds, at the highest speed.
pub const FASTEST_TICK_MILLISECONDS: u32 = 100;
/// Decrease of the tick period for each point of score, in milliseconds.
pub const SPEED_STEP_MILLISECONDS: u32 = 3;

/// Return the tick period for a score. The period decreases slowly with the
/// score and never goes below [`FASTEST_TICK_MILLISECONDS`].
pub const fn tick_period_milliseconds(score: u32) -> u32 {
    let faster = score.saturating_mul(SPEED_STEP_MILLISECONDS);
    let range = SLOWEST_TICK_MILLISECONDS - FASTEST_TICK_MILLISECONDS;
    SLOWEST_TICK_MILLISECONDS - if faster > range { range } else { faster }
}

/// A position on the grid. The origin is the top left cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub x: u8,
    pub y: u8,
}

impl Cell {
    /// Return the cell at the given row-major index.
    const fn from_index(index: usize) -> Self {
        Self {
            x: (index % WIDTH) as u8,
            y: (index / WIDTH) as u8,
        }
    }

    const fn index(self) -> usize {
        self.y as usize * WIDTH + self.x as usize
    }
}

/// A direction of movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    /// Return the opposite direction.
    pub const fn opposite(self) -> Self {
        match self {
            Self::Up => Self::Down,
            Self::Down => Self::Up,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    const fn offset(self) -> (i16, i16) {
        match self {
            Self::Up => (0, -1),
            Self::Down => (0, 1),
            Self::Left => (-1, 0),
            Self::Right => (1, 0),
        }
    }
}

/// Phase of a game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Over,
}

/// Result of one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The line moved to a free cell.
    Moved,
    /// The line moved onto the food. The score increased and the food moved.
    Ate,
    /// The line hit a wall or itself. The game is over and nothing moved.
    Collided,
}

/// Description of one step, for the interface to update only what changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub outcome: Outcome,
    /// The head after the step. After a collision, the head before the step.
    pub head: Cell,
    /// The cell that the tail left. `None` when the line grew or collided.
    pub vacated: Option<Cell>,
    /// The line has one more segment than before the step.
    pub grew: bool,
    /// The food after the step.
    pub food: Cell,
}

/// A deterministic random generator (xorshift32). It is small and fast on
/// 32-bit targets. It is not suitable for security.
#[derive(Clone, Copy, Debug)]
pub struct Random(u32);

impl Random {
    /// Create a generator. A zero seed gives a fixed non-zero state, because
    /// the generator must never hold zero.
    pub const fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    pub fn next_value(&mut self) -> u32 {
        let mut state = self.0;
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        self.0 = state;
        state
    }

    /// Return a value below `bound`, which must not be zero. The modulo bias
    /// is below one part in 6 million for the bounds of the grid.
    pub fn below(&mut self, bound: u32) -> u32 {
        self.next_value() % bound
    }
}

/// The state of one game.
pub struct Game {
    /// Ring buffer of the segments, from the tail to the head.
    ring: [Cell; MAXIMUM_LENGTH],
    first: usize,
    length: usize,
    /// One bit for each cell that the line covers.
    occupied: [u8; CELLS.div_ceil(8)],
    direction: Direction,
    pending: [Direction; PENDING_TURNS],
    pending_count: usize,
    food: Cell,
    score: u32,
    state: State,
    random: Random,
}

impl Game {
    /// Start a game with the line in the middle of the grid, heading right.
    pub fn new(seed: u32) -> Self {
        let mut game = Self {
            ring: [Cell { x: 0, y: 0 }; MAXIMUM_LENGTH],
            first: 0,
            length: 0,
            occupied: [0; CELLS.div_ceil(8)],
            direction: Direction::Right,
            pending: [Direction::Right; PENDING_TURNS],
            pending_count: 0,
            food: Cell { x: 0, y: 0 },
            score: 0,
            state: State::Running,
            random: Random::new(seed),
        };
        let head_x = WIDTH / 2;
        let y = (HEIGHT / 2) as u8;
        for offset in 0..INITIAL_LENGTH {
            let x = (head_x + 1 + offset - INITIAL_LENGTH) as u8;
            game.push(Cell { x, y });
        }
        game.place_food();
        game
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn score(&self) -> u32 {
        self.score
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    pub fn food(&self) -> Cell {
        self.food
    }

    /// Return the number of segments.
    pub fn length(&self) -> usize {
        self.length
    }

    /// Return a segment. Index 0 is the tail and `length() - 1` is the head.
    pub fn segment(&self, index: usize) -> Cell {
        assert!(index < self.length, "segment index out of range");
        self.ring[(self.first + index) % MAXIMUM_LENGTH]
    }

    pub fn head(&self) -> Cell {
        self.segment(self.length - 1)
    }

    pub fn tail(&self) -> Cell {
        self.segment(0)
    }

    /// Return whether the line covers a cell.
    pub fn is_occupied(&self, cell: Cell) -> bool {
        let index = cell.index();
        self.occupied[index / 8] & (1 << (index % 8)) != 0
    }

    /// Return the time between two steps for the current score.
    pub fn tick_period_milliseconds(&self) -> u32 {
        tick_period_milliseconds(self.score)
    }

    /// Queue a turn for the next step. The call ignores a direction equal to
    /// the previous one and a reversal into the neck. A reversal is always
    /// ignored, even in the first step. The call keeps at most two turns, so
    /// that two quick inputs inside one tick both take effect in order.
    /// Returns `true` when the turn is queued.
    pub fn turn(&mut self, direction: Direction) -> bool {
        if self.state != State::Running || self.pending_count == PENDING_TURNS {
            return false;
        }
        let last = if self.pending_count == 0 {
            self.direction
        } else {
            self.pending[self.pending_count - 1]
        };
        if direction == last || direction == last.opposite() {
            return false;
        }
        self.pending[self.pending_count] = direction;
        self.pending_count += 1;
        true
    }

    /// Advance the game by one step.
    pub fn step(&mut self) -> Step {
        let head = self.head();
        if self.state == State::Over {
            return self.collision(head);
        }
        if self.pending_count > 0 {
            self.direction = self.pending[0];
            self.pending[0] = self.pending[1];
            self.pending_count -= 1;
        }
        let (offset_x, offset_y) = self.direction.offset();
        let next_x = head.x as i16 + offset_x;
        let next_y = head.y as i16 + offset_y;
        if next_x < 0 || next_y < 0 || next_x >= WIDTH as i16 || next_y >= HEIGHT as i16 {
            return self.collision(head);
        }
        let next = Cell {
            x: next_x as u8,
            y: next_y as u8,
        };
        let eating = next == self.food;
        // The tail leaves its cell in the same step, so the head may enter it,
        // unless the line grows. The food never lies on the line, so a step
        // onto the food never enters the tail cell.
        if self.is_occupied(next) && next != self.tail() {
            return self.collision(head);
        }
        let grows = eating && self.length < MAXIMUM_LENGTH;
        let vacated = if grows {
            None
        } else {
            let tail = self.tail();
            self.release_tail();
            Some(tail)
        };
        self.push(next);
        if eating {
            self.score += 1;
            self.place_food();
        }
        Step {
            outcome: if eating { Outcome::Ate } else { Outcome::Moved },
            head: next,
            vacated,
            grew: grows,
            food: self.food,
        }
    }

    fn collision(&mut self, head: Cell) -> Step {
        self.state = State::Over;
        Step {
            outcome: Outcome::Collided,
            head,
            vacated: None,
            grew: false,
            food: self.food,
        }
    }

    fn push(&mut self, cell: Cell) {
        debug_assert!(self.length < MAXIMUM_LENGTH);
        self.ring[(self.first + self.length) % MAXIMUM_LENGTH] = cell;
        self.length += 1;
        let index = cell.index();
        self.occupied[index / 8] |= 1 << (index % 8);
    }

    fn release_tail(&mut self) {
        let index = self.tail().index();
        self.occupied[index / 8] &= !(1 << (index % 8));
        self.first = (self.first + 1) % MAXIMUM_LENGTH;
        self.length -= 1;
    }

    /// Put the food on a uniformly random free cell. The search skips whole
    /// bytes of the occupancy bits, which is faster than a scan of the cells in
    /// an interpreter.
    fn place_food(&mut self) {
        let free = (CELLS - self.length) as u32;
        let mut choice = self.random.below(free);
        for (byte_index, &byte) in self.occupied.iter().enumerate() {
            let free_in_byte = 8 - byte.count_ones();
            if choice >= free_in_byte {
                choice -= free_in_byte;
                continue;
            }
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    continue;
                }
                if choice == 0 {
                    self.food = Cell::from_index(byte_index * 8 + bit);
                    return;
                }
                choice -= 1;
            }
        }
        unreachable!("a free cell always exists below the maximum length");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a game with an exact line (tail first), direction and food.
    fn game_with(line: &[(u8, u8)], direction: Direction, food: (u8, u8)) -> Game {
        let mut game = Game::new(1);
        game.ring = [Cell { x: 0, y: 0 }; MAXIMUM_LENGTH];
        game.occupied = [0; CELLS.div_ceil(8)];
        game.first = 0;
        game.length = 0;
        for &(x, y) in line {
            game.push(Cell { x, y });
        }
        game.direction = direction;
        game.pending_count = 0;
        game.food = Cell {
            x: food.0,
            y: food.1,
        };
        game
    }

    #[test]
    fn the_head_into_the_body_ends_the_game() {
        // A line curled into a hook. Moving up enters the second segment.
        let mut game = game_with(
            &[(10, 10), (11, 10), (12, 10), (12, 11), (11, 11)],
            Direction::Left,
            (0, 0),
        );
        assert!(game.turn(Direction::Up));
        let step = game.step();
        assert_eq!(step.outcome, Outcome::Collided);
        assert_eq!(step.head, Cell { x: 11, y: 11 });
        assert_eq!(game.state(), State::Over);
        assert_eq!(game.length(), 5);
    }

    #[test]
    fn the_head_may_enter_the_cell_that_the_tail_leaves() {
        // A square of four cells. The head moves up into the tail cell, which the
        // tail leaves in the same step.
        let mut game = game_with(
            &[(10, 10), (11, 10), (11, 11), (10, 11)],
            Direction::Left,
            (0, 0),
        );
        assert!(game.turn(Direction::Up));
        let step = game.step();
        assert_eq!(step.outcome, Outcome::Moved);
        assert_eq!(step.head, Cell { x: 10, y: 10 });
        assert_eq!(step.vacated, Some(Cell { x: 10, y: 10 }));
        assert_eq!(game.state(), State::Running);
        assert!(game.is_occupied(Cell { x: 10, y: 10 }));
        assert_eq!(game.tail(), Cell { x: 11, y: 10 });
    }

    /// The cells of a line that fills rows in a serpentine, from the tail.
    fn serpentine() -> [(u8, u8); MAXIMUM_LENGTH] {
        let mut cells = [(0, 0); MAXIMUM_LENGTH];
        for (index, cell) in cells.iter_mut().enumerate() {
            let row = index / WIDTH;
            let column = index % WIDTH;
            let x = if row.is_multiple_of(2) {
                column
            } else {
                WIDTH - 1 - column
            };
            *cell = (x as u8, row as u8);
        }
        cells
    }

    #[test]
    fn eating_at_the_maximum_length_scores_without_growing() {
        // A full line in a serpentine. The food lies in the row below the head.
        let line = serpentine();
        let head = line[MAXIMUM_LENGTH - 1];
        let below = (head.0, head.1 + 1);
        let mut game = game_with(&line, Direction::Down, below);
        assert_eq!(game.length(), MAXIMUM_LENGTH);
        let step = game.step();
        assert_eq!(step.outcome, Outcome::Ate);
        assert!(!step.grew);
        assert_eq!(step.vacated, Some(Cell { x: 0, y: 0 }));
        assert_eq!(game.length(), MAXIMUM_LENGTH);
        assert_eq!(game.score(), 1);
        assert_eq!(
            game.head(),
            Cell {
                x: below.0,
                y: below.1
            }
        );
        assert!(!game.is_occupied(Cell { x: 0, y: 0 }));
        assert!(!game.is_occupied(game.food()));
        assert_ne!(game.food(), game.head());
    }

    #[test]
    fn the_line_grows_up_to_the_maximum_length_and_not_beyond() {
        // One segment short of the maximum, with the food on the next cell of
        // the serpentine: the last growth.
        let full = serpentine();
        let head = full[MAXIMUM_LENGTH - 2];
        let next = full[MAXIMUM_LENGTH - 1];
        let direction = if next.1 > head.1 {
            Direction::Down
        } else if next.0 > head.0 {
            Direction::Right
        } else {
            Direction::Left
        };
        let mut game = game_with(&full[..MAXIMUM_LENGTH - 1], direction, next);
        let step = game.step();
        assert!(step.grew);
        assert_eq!(game.length(), MAXIMUM_LENGTH);
        // Any further food leaves the length unchanged.
        let head = game.head();
        let below = (head.x, head.y + 1);
        game.food = Cell {
            x: below.0,
            y: below.1,
        };
        game.direction = Direction::Down;
        game.pending_count = 0;
        let step = game.step();
        assert_eq!(step.outcome, Outcome::Ate);
        assert!(!step.grew);
        assert_eq!(game.length(), MAXIMUM_LENGTH);
    }

    #[test]
    fn the_ring_buffer_wraps_around_without_losing_segments() {
        let mut game = Game::new(3);
        for round in 0..(3 * MAXIMUM_LENGTH) {
            // Walk right and left along two rows so that the ring index wraps.
            let direction = match (round / 10) % 4 {
                0 => Direction::Right,
                1 => Direction::Down,
                2 => Direction::Left,
                _ => Direction::Up,
            };
            game.turn(direction);
            let before = game.length();
            let step = game.step();
            if step.outcome == Outcome::Collided {
                break;
            }
            assert!(game.length() == before || game.length() == before + 1);
            let counted = (0..CELLS)
                .filter(|&index| game.is_occupied(Cell::from_index(index)))
                .count();
            assert_eq!(counted, game.length());
        }
    }

    #[test]
    fn food_reaches_every_free_cell_and_never_a_covered_one() {
        let mut game = Game::new(1);
        let mut seen = [false; CELLS];
        for _ in 0..40_000 {
            game.place_food();
            let food = game.food();
            assert!(!game.is_occupied(food));
            seen[food.index()] = true;
        }
        for (index, &was_seen) in seen.iter().enumerate() {
            assert_eq!(
                was_seen,
                !game.is_occupied(Cell::from_index(index)),
                "cell {index}"
            );
        }
    }
}
