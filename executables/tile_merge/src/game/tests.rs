use super::*;

fn game(tiles: [u32; CELLS]) -> Game {
    Game {
        tiles,
        score: 0,
        random: 1,
    }
}

#[test]
fn each_tile_merges_once_in_travel_order() {
    let mut game = game([
        2, 2, 2, 2, //
        2, 0, 2, 4, //
        4, 4, 8, 0, //
        2, 2, 2, 0,
    ]);

    assert!(game.slide(Direction::Left));
    assert_eq!(
        game.tiles(),
        &[
            4, 4, 0, 0, //
            4, 4, 0, 0, //
            8, 8, 0, 0, //
            4, 2, 0, 0,
        ]
    );
    assert_eq!(game.score(), 24);
}

#[test]
fn every_direction_uses_the_same_merge_rule() {
    for (direction, destination) in [
        (Direction::Left, 4),
        (Direction::Right, 7),
        (Direction::Up, 1),
        (Direction::Down, 13),
    ] {
        let start = if matches!(direction, Direction::Left | Direction::Right) {
            [5, 7]
        } else {
            [5, 13]
        };
        let mut game = game([0; CELLS]);
        for index in start {
            game.tiles[index] = 4;
        }

        assert!(game.slide(direction));
        let mut expected = [0; CELLS];
        expected[destination] = 8;
        assert_eq!(game.tiles(), &expected);
        assert_eq!(game.score(), 8);
    }
}

#[test]
fn blocked_move_preserves_board_score_and_random_state() {
    let mut game = game([2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let before = *game.tiles();

    assert!(!game.play(Direction::Left));
    assert_eq!(game.tiles(), &before);
    assert_eq!(game.score(), 0);
    assert_eq!(game.random, 1);
    assert!(game.play(Direction::Right));
    assert_eq!(game.tiles()[3], 2);
    assert_eq!(game.tiles().iter().filter(|&&tile| tile != 0).count(), 2);
}

#[test]
fn new_and_restarted_games_spawn_two_tiles_from_the_seed() {
    let mut first = Game::new(0);
    let mut second = Game::new(0);
    for _ in 0..8 {
        assert_eq!(first.tiles(), second.tiles());
        assert_eq!(first.tiles().iter().filter(|&&tile| tile != 0).count(), 2);
        assert!(first.tiles().iter().all(|tile| matches!(tile, 0 | 2 | 4)));
        first.score = 64;
        first.restart();
        second.restart();
        assert_eq!(first.score(), 0);
    }
}

#[test]
fn spawn_can_place_either_value_in_the_only_empty_cell() {
    let mut seen = [false; 2];
    for seed in 1..=64 {
        let mut game = game([8; CELLS]);
        game.random = seed;
        game.tiles[4] = 0;
        game.spawn();
        let tile = game.tiles()[4];
        assert!(matches!(tile, 2 | 4));
        seen[(tile / 2 - 1) as usize] = true;
        game.tiles[4] = 8;
        game.spawn();
        assert_eq!(game.tiles(), &[8; CELLS]);
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn a_full_board_loses_only_without_an_adjacent_match() {
    let mut game = game([
        2, 4, 2, 4, //
        4, 2, 4, 2, //
        2, 4, 2, 4, //
        4, 2, 4, 2,
    ]);
    assert!(game.is_over());
    game.tiles[0] = 4;
    assert!(!game.is_over());
    game.tiles[0] = 0;
    assert!(!game.is_over());
}
