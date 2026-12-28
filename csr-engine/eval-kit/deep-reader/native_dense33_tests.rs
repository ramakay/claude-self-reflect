use super::*;

fn basis(index: usize, sign: f32) -> [f32; DENSE_DIM] {
    let mut row = [0.0; DENSE_DIM];
    row[index] = sign;
    row
}

#[test]
fn dense_and_mean_rank_eligible_handles_in_stable_order() {
    let e0 = basis(0, 1.0);
    let e1 = basis(1, 1.0);
    let mut mixed = [0.0; DENSE_DIM];
    mixed[0] = std::f32::consts::FRAC_1_SQRT_2;
    mixed[1] = std::f32::consts::FRAC_1_SQRT_2;
    let rows = [e0, e1, mixed, basis(0, -1.0), basis(2, 1.0), e0].concat();
    let eligible = [true, true, true, true, true, false];
    let result = rank_dense(&rows, &eligible, &[e0, e1].concat()).unwrap();
    assert_eq!(
        result.dense_ranks,
        vec![vec![0, 2, 1, 4, 3], vec![1, 2, 0, 3, 4]]
    );
    assert_eq!(result.semantic, vec![2, 0, 1, 4, 3]);
    let original = rank_dense(&rows, &eligible, &e0).unwrap();
    assert_eq!(original.dense_ranks[0], original.semantic);
    let four = rank_dense(&rows, &eligible, &[e0, e1, e0, e1].concat()).unwrap();
    assert_eq!(four.semantic, result.semantic);
    assert_eq!(
        four.dense_ranks,
        vec![
            result.dense_ranks[0].clone(),
            result.dense_ranks[1].clone(),
            result.dense_ranks[0].clone(),
            result.dense_ranks[1].clone()
        ]
    );
}

#[test]
fn full_mean_rank_and_top_two_hundred_have_unique_handles() {
    let query = basis(383, 1.0);
    let rows = vec![query; 220].concat();
    let mut eligible = vec![true; 220];
    eligible[4] = false;
    eligible[100] = false;
    let expected: Vec<_> = (0..220).filter(|&index| eligible[index]).collect();
    let ranked = rank_dense(&rows, &eligible, &query).unwrap();
    assert_eq!(ranked.semantic, expected);
    assert_eq!(ranked.dense_ranks[0], expected[..DENSE_LIMIT]);
    let empty = rank_dense(&[], &[], &query).unwrap();
    assert_eq!(
        empty,
        DenseRanks {
            dense_ranks: vec![vec![]],
            semantic: vec![]
        }
    );
}

#[test]
fn invalid_shapes_and_vectors_fail_closed() {
    let good = basis(0, 1.0);
    assert_eq!(
        rank_dense(&good[..383], &[true], &good),
        Err(DenseError::InvalidRowShape)
    );
    assert_eq!(
        rank_dense(&good, &[], &good),
        Err(DenseError::InvalidRowShape)
    );
    assert_eq!(
        rank_dense(&good, &[true], &[]),
        Err(DenseError::InvalidQueryShape)
    );
    assert_eq!(
        rank_dense(&good, &[true], &good[..383]),
        Err(DenseError::InvalidQueryShape)
    );
    assert_eq!(
        rank_dense(&good, &[true], &[good; 5].concat()),
        Err(DenseError::InvalidQueryShape)
    );
    assert_eq!(
        rank_dense(&good, &[true], &[0.0; DENSE_DIM]),
        Err(DenseError::InvalidQueryVector(0))
    );
    assert_eq!(
        rank_dense(&[0.0; DENSE_DIM], &[true], &good),
        Err(DenseError::InvalidRowVector(0))
    );
    assert_eq!(
        rank_dense(&[0.0; DENSE_DIM], &[false], &good).unwrap(),
        DenseRanks {
            dense_ranks: vec![vec![]],
            semantic: vec![]
        }
    );
    let mut invalid = good;
    invalid[3] = f32::NAN;
    assert_eq!(
        rank_dense(&good, &[true], &invalid),
        Err(DenseError::InvalidQueryVector(0))
    );
    assert_eq!(
        rank_dense(&[good, invalid].concat(), &[true, true], &good),
        Err(DenseError::InvalidRowVector(1))
    );
    invalid[3] = f32::INFINITY;
    assert_eq!(
        rank_dense(&invalid, &[true], &good),
        Err(DenseError::InvalidRowVector(0))
    );
}
