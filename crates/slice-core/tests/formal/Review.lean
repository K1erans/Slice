import Std

/- Decision rules in slice-core/src/read.rs and read/patches.rs.
   The Rust regression tests check the Git and byte parsing boundaries. -/
namespace Slice

-- Stash paths after Git has produced the two lists for the same object.
def preview (work index : List String) : List String :=
  work ++ index.filter (fun path => !work.contains path)

theorem preview_coverage (work index : List String) (path : String) :
    path ∈ preview work index ↔ path ∈ work ∨ path ∈ index := by
  by_cases h : path ∈ work <;> simp [preview, h]

theorem preview_unique {work index : List String} (hw : work.Nodup) (hi : index.Nodup) :
    (preview work index).Nodup := by
  refine List.nodup_append.mpr ⟨hw, List.Pairwise.filter _ hi, ?_⟩
  intro a ha b hb eq
  subst b
  simp [ha] at hb

-- Git section boundaries are already identified. Keep the decoding result
-- separate from hunk selection and the display size budget.
def decode (bytes : ByteArray) : Option String :=
  (String.fromUTF8? bytes).filter (fun s => !s.contains '\x00')

theorem valid_section (before after : List ByteArray) (s : String)
    (text : s.contains '\x00' = false) :
    (before ++ s.toUTF8 :: after).map decode =
      before.map decode ++ some s :: after.map decode := by
  have h : String.fromUTF8? s.toUTF8 = some s := by
    simp [String.fromUTF8?, s.isValidUTF8]
  simp only [List.map_append, List.map_cons, decode, h, Option.filter, text]
  rfl

theorem invalid_section (bytes : ByteArray) (bad : ¬ bytes.IsValidUTF8) :
    decode bytes = none := by
  simp [decode, String.fromUTF8?, bad]

-- Model the ordered config records returned by Git, including duplicate keys.
abbrev Entry := String × String
abbrev Config := List Entry

def conversion (e : Entry) : Bool :=
  let key := e.1
  ["core.autocrlf", "core.eol", "core.safecrlf", "core.attributesfile",
   "core.checkroundtripencoding"].contains key ||
  (key.startsWith "filter." &&
    (key.endsWith ".clean" || key.endsWith ".process" || key.endsWith ".required"))

def included (e : Entry) : Bool :=
  ["user.", "author.", "committer.", "remote.", "branch.", "url."].any
    (fun p => e.1.startsWith p) || conversion e

-- Even when a config contains other keys, the probe retains every conversion
-- record and its order. In particular, setting core.autocrlf alters that list.
theorem conversions_retained (cfg : Config) :
    (cfg.filter included).filter conversion = cfg.filter conversion := by
  rw [List.filter_filter]
  congr 1
  funext e
  cases h : conversion e <;> simp [included, h]

structure Review where
  bytes : ByteArray
  config : Config

-- Compare pre-hash data. Equal stamps are assumed to imply equality of these
-- inputs for the two observations. Other reasons to reject are immaterial.
def probe (r : Review) := (r.bytes, r.config.filter included)

def stage (clean : ByteArray → Config → ByteArray) (reviewed current : Review)
    (index : Option ByteArray) : Bool × Option ByteArray :=
  if probe reviewed = probe current then
    (true, some (clean current.bytes (current.config.filter conversion)))
  else
    (false, index)

theorem changed_conversion_rejected (clean : ByteArray → Config → ByteArray)
    (r c : Review) (index : Option ByteArray)
    (changed : r.config.filter conversion ≠ c.config.filter conversion) :
    stage clean r c index = (false, index) := by
  have stale : probe r ≠ probe c := by
    intro h
    apply changed
    simpa only [probe, conversions_retained] using
      congrArg (fun p => p.2.filter conversion) h
  simp [stage, stale]

-- The exact Tear sequence, for any bytes, prior config, and index.
theorem enable_autocrlf_rejected (clean : ByteArray → Config → ByteArray)
    (r : Review) (index : Option ByteArray) :
    stage clean r { r with config := r.config ++ [("core.autocrlf", "input")] } index =
      (false, index) := by
  apply changed_conversion_rejected
  have keep : conversion ("core.autocrlf", "input") = true := by decide
  intro h
  have sizes := congrArg List.length h
  simp [List.filter_append, keep] at sizes

-- For any deterministic clean conversion with stable external inputs, an
-- accepted write stages exactly the bytes the same conversion yielded at review.
theorem accepted_matches_review (clean : ByteArray → Config → ByteArray)
    (r c : Review) (index : Option ByteArray) (ok : (stage clean r c index).1 = true) :
    (stage clean r c index).2 = some (clean r.bytes (r.config.filter conversion)) := by
  unfold stage at *
  split <;> rename_i h
  · have bytes : r.bytes = c.bytes := congrArg Prod.fst h
    have cfg : r.config.filter conversion = c.config.filter conversion := by
      simpa only [probe, conversions_retained] using
        congrArg (fun p => p.2.filter conversion) h
    rw [bytes, cfg]
  · simp [h] at ok

end Slice
