pub const SIDE: usize = 4;
pub const CELLS: usize = SIDE * SIDE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[cfg(test)]
mod tests;

pub struct Game {
    tiles: [u32; CELLS],
    score: u64,
    random: u32,
}

impl Game {
    pub fn new(seed: u32) -> Self {
        let mut game = Self {
            tiles: [0; CELLS],
            score: 0,
            // Xorshift must start with a nonzero state.
            random: seed.max(1),
        };
        game.restart();
        game
    }

    pub fn tiles(&self) -> &[u32; CELLS] {
        &self.tiles
    }

    pub fn score(&self) -> u64 {
        self.score
    }

    pub fn restart(&mut self) {
        self.tiles = [0; CELLS];
        self.score = 0;
        self.spawn();
        self.spawn();
    }

    pub fn play(&mut self, direction: Direction) -> bool {
        if !self.slide(direction) {
            return false;
        }
        self.spawn();
        true
    }

    pub fn is_over(&self) -> bool {
        self.tiles.iter().enumerate().all(|(index, &tile)| {
            tile != 0
                && (index % SIDE == SIDE - 1 || self.tiles[index + 1] != tile)
                && (index / SIDE == SIDE - 1 || self.tiles[index + SIDE] != tile)
        })
    }

    fn slide(&mut self, direction: Direction) -> bool {
        let mut changed = false;
        for line in 0..SIDE {
            let indices = core::array::from_fn::<_, SIDE, _>(|offset| match direction {
                Direction::Left => line * SIDE + offset,
                Direction::Right => line * SIDE + (SIDE - 1 - offset),
                Direction::Up => offset * SIDE + line,
                Direction::Down => (SIDE - 1 - offset) * SIDE + line,
            });
            let mut merged = [0; SIDE];
            let mut write = 0;
            let mut pending = 0;
            for tile in indices.map(|index| self.tiles[index]) {
                if tile == 0 {
                    continue;
                }
                if tile == pending {
                    let sum = tile * 2;
                    merged[write] = sum;
                    write += 1;
                    self.score += u64::from(sum);
                    pending = 0;
                } else {
                    if pending != 0 {
                        merged[write] = pending;
                        write += 1;
                    }
                    pending = tile;
                }
            }
            if pending != 0 {
                merged[write] = pending;
            }
            for (index, tile) in indices.into_iter().zip(merged) {
                changed |= self.tiles[index] != tile;
                self.tiles[index] = tile;
            }
        }
        changed
    }

    fn spawn(&mut self) {
        let empty = self.tiles.iter().filter(|&&tile| tile == 0).count();
        if empty == 0 {
            return;
        }
        let choice = ((u64::from(self.next_random()) * empty as u64) >> 32) as usize;
        let tile = if self.next_random().is_multiple_of(10) {
            4
        } else {
            2
        };
        if let Some(cell) = self.tiles.iter_mut().filter(|cell| **cell == 0).nth(choice) {
            *cell = tile;
        }
    }

    fn next_random(&mut self) -> u32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random
    }
}
