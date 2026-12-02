use std::hint::black_box;
use std::str::FromStr;

use criterion::{criterion_group, BatchSize, Criterion};
use sokoban_core::{
    solver::{Solver, Strategy},
    Level,
};

use super::utils::*;

fn a_star_search(c: &mut Criterion) {
    let mut bench_solve = |level: Level| {
        c.bench_function(
            &format!("Solver::a_star_search '{}'", level.metadata()["title"]),
            |b| {
                let solver = black_box(Solver::new(level.map().clone(), Strategy::Fast));
                b.iter(|| {
                    solver.a_star_search().unwrap();
                })
            },
        );
    };

    let level = Level::from_str(PATH).unwrap();
    bench_solve(level);

    let level = load_level_from_file("assets/BoxWorld_100.xsb", 3);
    bench_solve(level);
}

fn cold_a_star_search(c: &mut Criterion) {
    let mut group = c.benchmark_group("cold A*");
    for (pack, number, strategy) in [
        ("BoxWorld_100", 3, Strategy::Fast),
        ("Microban_155", 10, Strategy::OptimalMove),
        ("Microban II_135", 72, Strategy::Fast),
    ] {
        let level = load_level_from_file(format!("assets/{pack}.xsb"), number);
        group.bench_function(format!("{pack} #{number} {strategy:?}"), |b| {
            b.iter_batched(
                || Solver::new(level.map().clone(), strategy),
                |solver| solver.a_star_search().unwrap(),
                BatchSize::PerIteration,
            )
        });
    }
    group.finish();
}

// fn ida_star_search(c: &mut Criterion) {
// let mut bench_solve = |level: Level| {
// c.bench_function(
// &format!("Solver::ida_star_search '{}'", level.metadata()["title"]),
// |b| {
// let solver = black_box(Solver::new(level.map().clone(), Strategy::Fast));
// b.iter(|| {
// solver.ida_star_search().unwrap();
// })
// },
// );
// };
//
// let level = Level::from_str(PATH).unwrap();
// bench_solve(level);
//
// let level = load_level_from_file("assets/BoxWorld_100.xsb", 3);
// bench_solve(level);
// }

fn tunnels(c: &mut Criterion) {
    let level = Level::from_str(PATH).unwrap();
    let solver = Solver::new(level.map().clone(), Strategy::Fast);
    solver.lower_bounds();
    c.bench_function("Solver::tunnels", |b| {
        let solver = solver.clone();
        b.iter(|| {
            black_box(solver.tunnels());
        })
    });
}

criterion_group!(benches, a_star_search, cold_a_star_search, tunnels);
