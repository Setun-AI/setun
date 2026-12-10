import Init
set_option maxRecDepth 4096
set_option maxHeartbeats 2000000
-- All placeholders are replaced only by bounded decimal Nat literals or hex.
def claimDigest : String := "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
theorem verifiedWork : (([1,2,3] : List Nat).foldl Nat.add 0 = 6) ∧ claimDigest = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" := by decide
#print axioms verifiedWork
