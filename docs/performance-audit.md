# Sokoban Core performance and memory audit

December 1, 2026 · `sokoban_core` 0.1.5 · revision `9959658` · arm64 macOS · rustc 1.100.1

**Change box-to-goal matching first, share A* state storage second, and reuse the player flood-fill buffer third.** Each change was tested independently in a temporary release build. The matching change also fixes a false `NoSolution` on solvable levels. The measurements below compare this crate with itself.

## Integrated implementation

The solver now uses exact Hungarian matching at every box count, shares canonical A* keys across the frontier and parent records, and reuses one board-sized flood buffer per search. The matcher stores its small working arrays inline. Push-space searches use reachability alone, and move-optimal search also records shortest walking distances. Both A* and IDA* solve the one-push, 23-box regression.

Validation also found a pre-existing error in freeze pruning. Microban #95 has four boxes frozen on goals next to an off-goal box that can still move. The original solver discarded the optimal path at move 24. The revised check removes boxes with an open axis until the remaining boxes are mutually blocked. The solver now replays the verified 25-move solution. All 149 published Microban minimum-move cases passed with replay. [Freeze check](../src/deadlock/freeze.rs) · [Position regression](../tests/deadlock.rs) · [Optimality tests](../tests/solver.rs)

| Release workload | Original | Integrated | Result |
|---|---:|---:|---|
| Microban II #72, Fast | 3,375 ms | 4.84 ms | Both replayed 107 moves, 14 pushes |
| Microban #145, Fast | 23.68 ms | 0.631 ms | Both replayed 50 moves, 18 pushes |
| BoxWorld #3, Fast | 0.410 ms | 0.242 ms | Both replayed 126 moves, 27 pushes |
| XSokoban #1, Fast | 15.30 ms | 7.85 ms | Both replayed 428 moves, 115 pushes |
| XSokoban #1, Fast, peak RSS | 15.38 MiB | 7.84 MiB | Complete solve |
| XSokoban #1, OptimalMove, peak RSS | 129.03 MiB | 34.73 MiB | Both reached the 10,000-pop limit |

Times are medians of seven fresh-process samples after a warm-up pair, alternating build order. RSS is the median of three processes per build. The baseline was revision `9959658`. The Criterion group `cold A*` covers small and many-box levels with a fresh solver per iteration. The remaining sections record the original audit and the isolated experiments at the baseline revision. [Cold benchmarks](../benches/benches/solver.rs)

## 1. Use polynomial-time matching for larger box counts

Every heuristic-cache miss builds a square matrix and runs subset dynamic programming. The solver consumes only the minimum cost, but the matcher also allocates predecessors for every subset and reconstructs an assignment. On this target the cost and predecessor arrays use 8 and 24 bytes per subset. Together they request **32 MiB at 20 boxes and 128 MiB at 22 boxes**, before the cost matrix or cache. Above 22, the matcher returns `None` unconditionally. IDA* interprets that result as proof of infeasibility. A* gives these nodes maximum priority value and can still find a solution, but loses heuristic guidance. [Matcher](../src/matching.rs) · [Heuristic](../src/solver/state.rs) · [Search loops](../src/solver.rs)

I parsed all 3,372 level entries in the 21 bundled XSB files using the crate's loader. **539 have more than 22 boxes** and 928 have at least 16. These counts include repeated puzzles across collections and boxes already on goals. A minimal reproduction has a middle row consisting of `#@$.`, 22 consecutive `*` tiles, and a closing `#`, between two solid wall rows. Pushing right solves it. With `OptimalPush`, baseline A* returns one move and one push, while IDA* returns `NoSolution`. The matching prototype solves it with both algorithms.

The prototype uses an exact, cost-only Hungarian assignment at eight or more boxes and keeps the current matcher below eight. Eight was an experimental cutoff. This changes the solver's private heuristic path and preserves the public assignment-returning function. The polynomial algorithm takes O(n³) time and O(n) working storage beyond the input matrix. A later refinement could repair just the moved box's row. That requires keeping box row identities stable when a push changes their sorted order. [Rust matching implementation with one-row updates](https://github.com/rkirov/sokoban-ai/blob/525b9b0da0f8107b098d24eb421d4ac3409367c6/src/matching.rs#L19)

| Fast A*, cold solver | Boxes | Baseline | Matching prototype | Result on both builds |
|---|---:|---:|---:|---|
| Microban #107 | 11 | 11.80 ms | 0.945 ms | 60 moves, 10 pushes |
| Microban #145 | 12 | 23.41 ms | 0.996 ms | 50 moves, 18 pushes |
| Microban II #72 | 16 | 3,324.46 ms | 7.31 ms | 107 moves, 14 pushes |
| XSokoban #4, two heap pops | 20 | 162.69 ms | 0.149 ms | Both hit the cap |

On the capped XSokoban #4 case, peak process RSS fell from **33.91 MiB to 1.84 MiB** in a separate paired measurement. The two-pop cap exercises startup and one expansion. The three Microban rows measure complete solves. The prototype also matched the existing DP cost or infeasibility result on 2,200 deterministic small matrices with forbidden edges.

For production, pick the small-box crossover on a size sweep with both sparse and dense matrices. Preserve the public assignment contract and the distinction between an unsupported input and a proved deadlock. Once that distinction is explicit, A* can discard children with a proved-impossible assignment before queueing them. Keep the 23-box one-push level as a regression for both searches.

## 2. Store each canonical A* state once

A* stores a full key in the best-cost map and two full keys in each child-to-parent entry. Frontier nodes carry another full state. On this build a `BoxSet` occupies 528 bytes, a `StateKey` 544 bytes and a `Node` 552 bytes. The best-cost and parent tuple layouts total **1,640 bytes per discovered non-root state** before hash-table spare capacity, heap entries, or the heuristic cache. A key also hashes all 64 bitset words when constructed. [A* loop](../src/solver.rs) · [Box layout and hash](../src/box_set.rs) · [State key](../src/solver/state.rs)

One prototype used a single table with best cost and parent, shared each immutable key through `Rc`, and put a key handle and costs in the heap. It retains full equality on collisions, exact player position for `OptimalMove`, stale-entry checks and cheaper-path reopening. It also avoids rebuilding a key at pop. This isolates the benefit of sharing before changing the box representation. Several Rust peers use indexed or arena-backed parents. [Arena and search nodes](https://github.com/martin-t/sokoban-solver/blob/31379b7a023ac4248697bdcf4314cc582a241d86/src/solver/mod.rs#L567) · [Indexed parent chain](https://github.com/rkirov/sokoban-ai/blob/525b9b0da0f8107b098d24eb421d4ac3409367c6/src/solver.rs#L291)

| XSokoban #1 | Baseline peak RSS | Shared keys peak RSS | Result |
|---|---:|---:|---|
| Fast, complete solve | 14.66 MiB | 7.97 MiB | Both replayed 428 moves, 115 pushes |
| OptimalMove, 10,000-pop cap | 128.95 MiB | 34.45 MiB | Both hit the cap |

I would adopt shared keys first. If allocation profiles still show one heap allocation per state dominating, compare it to integer IDs into an arena. Keep an exact state behind every ID and include the push count for tunnel-macro edges if storing push descriptors directly.

A separate, unmeasured opportunity is shrinking `BoxSet` inside the solver. Microban's median bounding rectangle is 81 cells and XSokoban's is 240. Two or four 64-bit words cover those median rectangles. An inline small-board representation with a full-size fallback, or sorted compact cell IDs on sparse boards, could reduce both copied bytes and hash work. A Rust enum with the existing 512-byte array inline in its largest variant still costs roughly that much for every instance. Compare actual `size_of`, allocations and peak RSS before choosing the representation. Incremental box hashes can then update the old and new squares per push while full equality resolves collisions. [Four-word search layout](https://github.com/david47k/boxbopper/blob/250ac2afceae93d000b4c9a1d1370eacf04803a2/level.rs#L45) · [Incremental box hashing](https://github.com/tadams42/sokoban-elements/blob/b0ae36d35e2b0cfd232a68cd9ac69c066ee67861/crates/manyban-engine/src/zobrist_hasher.rs#L326)

## 3. Reuse scratch space for player reachability

Push-space children currently build a hash set and queue to find the smallest reachable player square, then scan the set for that minimum. The flood marks a cell when popped, so several neighbors can enqueue it. The prototype changed just normalization. It reused a board-sized array of generation stamps and a stack, marked cells on insertion, and tracked the same minimum `(y, x)` during traversal. The separate distance BFS at expansion stayed in place. [Normalization](../src/solver/state.rs) · [Public reachability helpers](../src/path_finding/reachability.rs) · [Rust solver using reusable normalization storage](https://github.com/SzilvasiPeter/sokoban-solver-rs/blob/23f28e6471f6288b93315f95fc7d6b52f23f6222/src/lib.rs#L303)

| Cold A* workload | Baseline | Reusable flood | Result |
|---|---:|---:|---|
| BoxWorld #3, Fast | 0.424 ms | 0.376 ms | Both replayed 126 moves, 27 pushes |
| Microban #79, Fast | 0.354 ms | 0.301 ms | Both replayed 52 moves, 18 pushes |
| XSokoban #1, Fast, 1,500-pop cap | 11.729 ms | 9.041 ms | Both hit the cap |
| Microban #10, OptimalMove | 1.050 ms | 1.057 ms | Both replayed 89 moves, 21 pushes |

The two complete Fast solves took 11–15% less time. The move-optimal control bypasses normalization and showed no meaningful change. Follow up by computing walking distances only for `OptimalMove` and reusing buffers in the expansion BFS. IDA* can also pass already-normalized states and their heuristic down the recursion. Today it calls `canonical_key` and `Node::new` on successors already normalized by their creator. [Successor generation](../src/solver/node.rs) · [IDA* recursion](../src/solver.rs)

## Other opportunities worth a benchmark

- **Bound the IDA* heuristic cache by bytes.** The path-based visited set scales with depth, but the solver-wide cache holds up to one million entries. Its tuple alone is 536 bytes on this target, about 511 MiB of occupied payload at the entry limit. Table capacity adds more, and `clear()` retains the allocation. The inline eight-successor container also measures 4,432 bytes, and recursive calls retain pending siblings. Compare a smaller configurable cache and lightweight push descriptors at equal search budgets. Record cache hits and peak RSS together. [Cache](../src/solver.rs) · [Successor storage](../src/solver/node.rs) · [Push/undo DFS in Rust](https://github.com/hassek/SokobanSolver/blob/6f036697b0268a68f35fca64a1f973b187692939/src/solver.rs#L213)
- **Index static distances by floor cell and goal.** Store goal order once and reuse a dense distance row when building each matching matrix. Currently every miss rebuilds box and goal vectors and performs nested hash lookups. Measure memory on sparse, disconnected layouts as well as dense ones. The public `distance_matrix()` and `lower_bounds()` return concrete hash-map references, so preserve those interfaces with lazy compatibility views if needed. [Preprocessing](../src/solver/preprocess.rs) · [Heuristic](../src/solver/state.rs) · [Indexed board and per-goal distances](https://github.com/rkirov/sokoban-ai/blob/525b9b0da0f8107b098d24eb421d4ac3409367c6/src/level.rs#L24)
- **Speed up box-drag previews independently of search.** `box_move_waypoints` flood-fills the player region for every dequeued box-position/direction pair. Upstream now builds a biconnected-component graph once with the other boxes fixed, then tests whether the player can get from one side of the moving box to another. Benchmark with the existing waypoint fixture and check the full waypoint map and replay, including alternate approach directions. Walking-distance queries still require a shortest-path calculation. [Local waypoint search](../src/path_finding/box_paths.rs) · [Upstream implementation](https://github.com/ShenMian/soukoban/blob/3f6fa021ed0c33164cc51404dc182aa31dd75514/src/path_finding.rs#L221)

## The 20-library comparison

I ranked sources by relevance to this crate's search, memory layout, pathfinding, and replay. Discovery used the crates.io `sokoban` search sorted by downloads and GitHub's non-fork Rust repository search sorted by stars. I inspected manifests and Rust source, including GitHub-only library targets. I excluded the unrelated financial data-structure crate `lib-sokoban`, games with only a binary target, and tutorial duplicates. The table counts repositories once, including the two related crates in the tadams42 workspace. The separate `rkirov/sokoban-ai` binary solver supplied the polynomial-matching reference. Popularity was a discovery aid. The order below reflects applicability, and no third-party solver throughput was compared. [Crates.io discovery](https://crates.io/api/v1/crates?q=sokoban&sort=downloads&per_page=100) · [GitHub discovery](https://github.com/search?q=sokoban+language%3ARust+fork%3Afalse&type=repositories&s=stars&o=desc)

| Rank | Rust library project | What its source contributes to this audit | Primary source |
|---:|---|---|---|
| 1 | martin-t/sokoban-solver | Arena-backed states, borrowed predecessor links, and distinct push/move search costs. Closest reference for sharing state without losing the search objective. | [Search](https://github.com/martin-t/sokoban-solver/blob/31379b7a023ac4248697bdcf4314cc582a241d86/src/solver/mod.rs#L460) |
| 2 | ShenMian/soukoban | The upstream project has implemented the graph-cut waypoint idea present in this fork's TODO. Direct comparison for player-side connectivity around one moving box. | [Box pathfinding](https://github.com/ShenMian/soukoban/blob/3f6fa021ed0c33164cc51404dc182aa31dd75514/src/path_finding.rs#L221) |
| 3 | SzilvasiPeter/sokoban-solver-rs | Sorted inline box positions, reusable normalization buffers, and higher-cost-first tie breaking at equal priority. Its greedy goal assignment would need a separate admissibility check for optimal modes. | [Solver](https://github.com/SzilvasiPeter/sokoban-solver-rs/blob/23f28e6471f6288b93315f95fc7d6b52f23f6222/src/lib.rs#L10) |
| 4 | david47k/boxbopper | Four bitset words and player coordinates form the dynamic comparison payload. A useful small-board case for a size-adaptive representation. | [Compact state](https://github.com/david47k/boxbopper/blob/250ac2afceae93d000b4c9a1d1370eacf04803a2/level.rs#L45) |
| 5 | tadams42/sokoban-elements | Board-sized bit storage and the related manyban-engine crate's reversible Zobrist updates provide two independent ways to reduce full-state work. | [Board area](https://github.com/tadams42/sokoban-elements/blob/b0ae36d35e2b0cfd232a68cd9ac69c066ee67861/crates/sokoban-elements/src/board_area.rs#L54) · [Hasher](https://github.com/tadams42/sokoban-elements/blob/b0ae36d35e2b0cfd232a68cd9ac69c066ee67861/crates/manyban-engine/src/zobrist_hasher.rs#L326) |
| 6 | hassek/SokobanSolver | Applies a push, recurses, and undoes it on the same board. Useful precedent for reducing allocation and pending-state size in IDA*. | [Depth-first search](https://github.com/hassek/SokobanSolver/blob/6f036697b0268a68f35fca64a1f973b187692939/src/solver.rs#L213) |
| 7 | Avanta8/sokoban-solver | Pulls backward from targets to precompute valid box squares. Confirms that the existing local reverse-distance pass already covers this optimization. | [Pull search](https://github.com/Avanta8/sokoban-solver/blob/52dfc3b6d30c7ca247c20ed5df5046b6320f6098/src/solve/puller.rs#L15) |
| 8 | R1tschY/solve-sokoban | Weights pushes with player walking costs. Its per-candidate shortest-path queries illustrate why this crate should preserve one distance BFS per move-optimal expansion. | [Search step](https://github.com/R1tschY/solve-sokoban/blob/6ff1e5181d2ceb41f73bc146b82d4b8607d45149/src/solver.rs#L89) |
| 9 | Endle/Sokoban-naive-dfs | Encodes a visited key with two bits per board cell, including walls. Illustrates board-sized keys and the further saving available by keeping static walls outside the key. | [Key encoding](https://github.com/Endle/Sokoban-naive-dfs/blob/2b8206a07a9354b2ad2cde7d065b90b3761783a7/src/lib.rs#L60) |
| 10 | Azleur/sokoban-generator | Stores a predecessor index and direction in a vector-backed search tree. The parent representation transfers even though its puzzle uses sliding-piece rules. | [Tree nodes](https://github.com/Azleur/sokoban-generator/blob/1e60846b12293f3651a329ea04962bc6d736dfb9/src/play.rs#L75) |
| 11 | smartive/rust-sokoban-level-generator | Backtracks box placements from a target arrangement. Useful for generating known-reachable fixtures to test pruning and matching changes. | [Backtracking](https://github.com/smartive/rust-sokoban-level-generator/blob/e28220300eda226ed86922b34ab5a8563d758979/src/level.rs#L474) |
| 12 | tamuctf/sokoban | An independent flat-board verifier consumes a state and updates a move in place. Its design is useful for replay checks on puzzles supported by both parsers. | [Move verification](https://github.com/tamuctf/sokoban/blob/057cc1251ed6f47cc5e7539a7d141fe8babbd91a/src/lib.rs#L246) |
| 13 | matszpk/rust-sokoban | Borrows immutable level data and stores move directions for undo. Useful when evaluating a reversible IDA* board. | [Level state](https://github.com/matszpk/rust-sokoban/blob/77e9fa570316e3fe129938bf0ff066e988256c5d/src/level_state.rs#L30) |
| 14 | km19809/Pusher | Maintains a matched-goal count for a constant-time win test. A possible small follow-up to the full box scan on each pop. | [Win check](https://github.com/km19809/Pusher/blob/3fc005838713a2f18f6d3ff59b4b956856ad78cb/src/stage.rs#L205) |
| 15 | rusty-pizza/rust-sokoban | Applying an action returns its inverse. This offers a compact undo contract for a mutable search board. | [Action application](https://github.com/rusty-pizza/rust-sokoban/blob/d1da4e840178529b472dc34563e4ec1f23111566/src/level/action.rs#L28) |
| 16 | yzhs/sokoban | A vector and a cursor support undo/redo. Relevant to linear replay history, where one parent per action suffices. | [Undo history](https://github.com/yzhs/sokoban/blob/acbfdd58f129d9dcd79e2f0ecd3f885d6c53d8d2/src/undo.rs#L3) |
| 17 | renanmt/sokobanchy | Its history records the starting square, direction and whether a crate moved. Those are enough to undo a step without copying the board. | [Move records](https://github.com/renanmt/sokobanchy/blob/c4cce3fb6bd1b62551508d5e4e1225e8ae4ed2a6/src/game.rs#L233) |
| 18 | mystal/rusty-sokoban | Separates the tile map from sparse box coordinates. A simple baseline for evaluating small sorted box lists. | [World representation](https://github.com/mystal/rusty-sokoban/blob/f4b8377f6445eb5239615be04f5055cc8e4a1317/src/level.rs#L54) |
| 19 | israelyago/sokoban | Dynamic state holds the player and boxes, with goals borrowed from the level for the win check. Its set-based occupancy gives a sparse comparison point. | [Game state](https://github.com/israelyago/sokoban/blob/8f9d6c62b3b02e06deb5472d627b0ee4f1d64ab7/src/state.rs#L6) |
| 20 | tcosmo/sokowasm | Stores a static background and a separate foreground vector in its WebAssembly library. Useful for replay/UI layout, with limited direct benefit to the search loop. | [Board layers](https://github.com/tcosmo/sokowasm/blob/e99ced9c4ded9151fd271c04be0724dc220098b6/src/lib.rs#L64) |

## Measurement and regression criteria

Timing used release builds, identical level inputs and a fresh solver for every sample. Parsing and post-solve replay are outside the timed region. The timer includes solver construction from a cloned map, preprocessing on first use, search and action reconstruction. The baseline and prototype alternated execution order between pairs of samples. Matching figures are medians of seven samples after a warm-up pair. Flood-fill figures are medians of fifteen after a warm-up pair. A* memory figures are median process RSS from three fresh processes per build using macOS `/usr/bin/time -l`. The XSokoban #4 matching RSS figure is one pair. Timings are machine-specific. The changes were measured separately, so their effects need a combined measurement before release.

The repo's Criterion search benchmark constructs a solver outside the timed iteration. Its quick baseline was 195.27 µs for BoxWorld #3 and 82.38 ms for the large path fixture. Repeated iterations reuse lazy preprocessing and the matching cache. Retain that warm workload and add a cold solve, a many-box solve, and a fixed-pop memory workload. Record elapsed time, peak RSS, distinct states, heap pops, matching-cache misses, and replayed move/push counts. [Current benchmarks](../benches/benches/solver.rs)

All three isolated prototypes passed the default release test suite. The suite's ignored tests were skipped. Before shipping, run the full ignored Takaken move-count oracle, compare both optimal strategies to independent minima on small maps, exercise stale-entry reopening and tunnel-macro replay, and check matches with unreachable goal edges. The temporary matching differential test also exercised all-infeasible rows and columns among its generated small matrices. [Solver tests](../tests/solver.rs) · [Matching tests](../tests/matching.rs) · [Pathfinding tests](../tests/path_finding.rs)
