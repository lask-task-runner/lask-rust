import Within.Model

/-!
Reads the cases of `crates/lask-check/examples/within_cases.rs` and decides
each again with the model. A case where the two differ is printed, and the
exit code is 1.
-/

open Within

abbrev Read := StateT (List String) (Except String)

def word : Read String := do
  match ← get with
  | [] => throw "a word is missing"
  | w :: ws => set ws; return w

def nat : Read Nat := do
  let w ← word
  match w.toNat? with
  | some n => return n
  | none => throw s!"'{w}' is not a number"

def truth : Read Bool := do
  match ← word with
  | "true" => return true
  | "false" => return false
  | w => throw s!"'{w}' is not a truth value"

def times {α : Type} (read : Read α) : Nat → Read (List α)
  | 0 => return []
  | n + 1 => do return (← read) :: (← times read n)

def list {α : Type} (read : Read α) : Read (List α) := do times read (← nat)

def option {α : Type} (read : Read α) : Read (Option α) := do
  match ← word with
  | "-" => return none
  | "+" => return some (← read)
  | w => throw s!"'{w}' is neither - nor +"

/-- Reads a word, unless the next is another. -/
def orWord {α : Type} (w : String) (is : α) (read : Read α) : Read α := do
  if (← get).head? == some w then
    discard word
    return is
  read

def mode : Read Mode := do
  match ← word with
  | "none" => return .none
  | "ro" => return .ro
  | "rw" => return .rw
  | w => throw s!"'{w}' is not a mode"

def path : Read Path := list word

def table : Read Table := list (do return (← path, ← mode))

def volume : Read Volume := do
  let source ← match ← word with
    | "host" => Source.host <$> path
    | "base" => Source.base <$> path
    | "named" => Source.named <$> word
    | w => throw s!"'{w}' is not a source"
  return ⟨source, ← mode⟩

def entry : Read Entry := do
  let host ← match ← word with
    | "name" => Host.name <$> list word
    | "wildcard" => Host.wildcard <$> list word
    | "address" => Host.address <$> word
    | w => throw s!"'{w}' is not a host"
  return ⟨host, ← nat⟩

def listen : Read Listen := do return ⟨← word, ← option (do return (← nat, ← nat))⟩

def network {α : Type} (cls : NetClass → α) (egress : List Entry → α) : Read α := do
  match ← word with
  | "none" => return cls .none
  | "default" => return cls .default
  | "host" => return cls .host
  | "egress" => egress <$> list entry
  | w => throw s!"'{w}' is not a network"

def bound {α : Type} (read : Read α) : Read (Bound α) := orWord "any" .any (.listed <$> list read)

def profile : Read Profile := do
  match ← word with
  | "local" => return .local
  | "container" => return .container
  | w => throw s!"'{w}' is not a kind of environment"

def constraint : Read Constraint := do
  return {
    files := ← option table
    volumes := ← option (bound volume)
    outbound := ← option (network .cls .egress)
    inbound := ← option (bound listen)
    secrets := ← option (orWord "false" .none (.named <$> list word))
    runs := ← option (list profile) }

def access : Read Access := do
  match ← word with
  | "local" => return .host
  | "container" =>
    return Reach.access ⟨← option table, ← option (list volume), ← option (network .cls .egress),
      ← option (list listen)⟩
  | w => throw s!"'{w}' is not a use"

def verdict : Verdict → String
  | .fits => "fits"
  | .exceeds => "exceeds"
  | .unproven => "unproven"

structure Case where
  a : Constraint
  b : Constraint
  use : Access
  secret : Secret
  source : Source

def case : Read Case := do
  return ⟨← constraint, ← constraint, ← access, ⟨← truth, ← option word⟩, (← volume).source⟩

def decided (c : Case) : List String :=
  [toString (implies c.a c.b), toString (implies c.b c.a), toString (admitsNothing [c.a, c.b])]
    ++ [c.a, c.b].flatMap (fun k =>
      (check k c.use).map verdict ++ [toString (admitsSecret k c.secret)])
    ++ [toString c.source.hostEquivalent]

structure Counts where
  cases : Nat := 0
  differ : Nat := 0
  implied : Nat := 0
  fit : Nat := 0
  giveHost : Nat := 0

partial def compare (input : IO.FS.Stream) (n : Counts) : IO Counts := do
  let line ← input.getLine
  if line.isEmpty then return n
  let words := (line.trimAscii.toString.splitOn " ")
  match (case.run words : Except String (Case × List String)) with
  | .ok (c, "=>" :: rust) =>
    let model := decided c
    let differs := model != rust
    if differs then
      IO.println s!"differs: {line}  model: {" ".intercalate model}"
    compare input {
      cases := n.cases + 1
      differ := n.differ + differs.toNat
      implied := n.implied + (implies c.a c.b).toNat
      fit := n.fit + (within c.a c.use).toNat
      giveHost := n.giveHost + c.source.hostEquivalent.toNat }
  | .ok (_, rest) => throw <| .userError s!"left over: {rest} of {line}"
  | .error e => throw <| .userError s!"{e}, in {line}"

def main : IO UInt32 := do
  let n ← compare (← IO.getStdin) {}
  IO.println s!"{n.cases} cases, {n.differ} differ \
    ({n.implied} imply, {n.fit} uses fit, {n.giveHost} sources give the host)"
  return if n.differ == 0 && n.cases > 0 then 0 else 1
