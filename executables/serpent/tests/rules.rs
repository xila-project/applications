use serpent::game::{
    CELLS, Cell, Direction, FASTEST_TICK_MILLISECONDS, Game, HEIGHT, INITIAL_LENGTH, Outcome,
    Random, SLOWEST_TICK_MILLISECONDS, State, WIDTH, tick_period_milliseconds,
};

fn cells(game: &Game) -> Vec<Cell> {
    (0..game.length())
        .map(|index| game.segment(index))
        .collect()
}

/// Search for a seed that puts the food right of the head, so that the next
/// step eats it.
fn game_with_food_ahead() -> Game {
    for seed in 1..100_000 {
        let game = Game::new(seed);
        let head = game.head();
        if game.food()
            == (Cell {
                x: head.x + 1,
                y: head.y,
            })
        {
            return game;
        }
    }
    panic!("no seed puts the food ahead of the head");
}

#[test]
fn a_new_game_has_three_segments_heading_right_and_food_on_a_free_cell() {
    let game = Game::new(7);
    assert_eq!(game.length(), INITIAL_LENGTH);
    assert_eq!(game.direction(), Direction::Right);
    assert_eq!(game.state(), State::Running);
    assert_eq!(game.score(), 0);
    let line = cells(&game);
    assert_eq!(line[0], Cell { x: 14, y: 10 });
    assert_eq!(game.head(), Cell { x: 16, y: 10 });
    assert!(line.iter().all(|cell| game.is_occupied(*cell)));
    assert!(!game.is_occupied(game.food()));
}

#[test]
fn a_step_moves_the_head_and_vacates_the_tail() {
    let mut game = Game::new(7);
    let tail = game.tail();
    let step = game.step();
    if step.outcome == Outcome::Moved {
        assert_eq!(step.head, Cell { x: 17, y: 10 });
        assert_eq!(step.vacated, Some(tail));
        assert!(!game.is_occupied(tail));
        assert!(!step.grew);
        assert_eq!(game.length(), INITIAL_LENGTH);
    } else {
        assert_eq!(step.outcome, Outcome::Ate);
    }
    assert_eq!(game.head(), step.head);
}

#[test]
fn eating_grows_the_line_scores_and_moves_the_food() {
    let mut game = game_with_food_ahead();
    let eaten = game.food();
    let tail = game.tail();
    let step = game.step();
    assert_eq!(step.outcome, Outcome::Ate);
    assert!(step.grew);
    assert_eq!(step.vacated, None);
    assert_eq!(step.head, eaten);
    assert_eq!(game.length(), INITIAL_LENGTH + 1);
    assert_eq!(game.score(), 1);
    assert_eq!(game.tail(), tail);
    assert_ne!(game.food(), eaten);
    assert!(!game.is_occupied(game.food()));
    assert_eq!(step.food, game.food());
}

#[test]
fn the_line_hits_the_right_wall_and_the_game_ends() {
    let mut game = Game::new(7);
    let mut collided = None;
    for _ in 0..WIDTH {
        let step = game.step();
        if step.outcome == Outcome::Collided {
            collided = Some(step);
            break;
        }
    }
    let step = collided.expect("the line must reach the wall");
    assert_eq!(game.state(), State::Over);
    assert_eq!(step.head.x as usize, WIDTH - 1);
    assert_eq!(step.vacated, None);
    // A game that is over does not move.
    let head = game.head();
    assert_eq!(game.step().outcome, Outcome::Collided);
    assert_eq!(game.head(), head);
}

#[test]
fn a_reversal_is_ignored_and_a_second_turn_in_the_same_tick_applies_in_order() {
    let mut game = Game::new(7);
    assert!(!game.turn(Direction::Left), "reversal into the neck");
    assert!(!game.turn(Direction::Right), "same direction");
    assert!(game.turn(Direction::Up));
    assert!(!game.turn(Direction::Down), "reversal of the queued turn");
    assert!(game.turn(Direction::Left));
    assert!(!game.turn(Direction::Up), "the queue holds two turns");
    let head = game.head();
    let first = game.step();
    if first.outcome != Outcome::Collided {
        assert_eq!(
            first.head,
            Cell {
                x: head.x,
                y: head.y - 1
            }
        );
        assert_eq!(game.direction(), Direction::Up);
    }
    let second = game.step();
    assert_eq!(game.direction(), Direction::Left);
    assert_ne!(second.outcome, Outcome::Collided);
}

#[test]
fn food_placement_is_deterministic_and_never_on_the_line() {
    let mut first = Game::new(99);
    let mut second = Game::new(99);
    for _ in 0..200 {
        assert_eq!(first.food(), second.food());
        let a = first.step();
        let b = second.step();
        assert_eq!(a, b);
        if a.outcome == Outcome::Collided {
            break;
        }
        assert!(!first.is_occupied(first.food()));
    }
    assert_ne!(Game::new(1).food(), Game::new(2).food());
}

#[test]
fn the_random_generator_never_holds_zero_and_stays_below_the_bound() {
    let mut random = Random::new(0);
    for _ in 0..10_000 {
        assert_ne!(random.next_value(), 0);
    }
    let mut random = Random::new(5);
    for _ in 0..10_000 {
        assert!(random.below(CELLS as u32) < CELLS as u32);
    }
}

#[test]
fn the_grid_has_the_documented_size() {
    assert_eq!((WIDTH, HEIGHT, CELLS), (32, 20, 640));
}

#[test]
fn the_tick_period_decreases_slowly_with_the_score_and_has_a_floor() {
    assert_eq!(tick_period_milliseconds(0), SLOWEST_TICK_MILLISECONDS);
    assert_eq!(SLOWEST_TICK_MILLISECONDS, 200, "5 ticks per second");
    assert_eq!(FASTEST_TICK_MILLISECONDS, 100, "10 ticks per second");
    let mut previous = tick_period_milliseconds(0);
    for score in 1..100 {
        let period = tick_period_milliseconds(score);
        assert!(period <= previous);
        assert!(previous - period <= 5, "the speed rises slowly");
        assert!(period >= FASTEST_TICK_MILLISECONDS);
        previous = period;
    }
    assert_eq!(
        tick_period_milliseconds(u32::MAX),
        FASTEST_TICK_MILLISECONDS
    );
}
