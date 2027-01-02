/-!
# The model

What `crates/lask-check/src/access` decides, written again in Lean: whether a
use is within an access constraint (`check`), and whether one constraint
implies another (`implies`). Spec 10.11.

It begins after parsing: a path is the list of its components, normalized, and
a domain name the list of its labels. `Compare.lean` holds the Rust functions
to these on random input.
-/

namespace Within

inductive Mode | none | ro | rw
  deriving DecidableEq, Repr

def Mode.rank : Mode → Nat
  | .none => 0 | .ro => 1 | .rw => 2

instance : LE Mode := ⟨fun a b => a.rank ≤ b.rank⟩
instance (a b : Mode) : Decidable (a ≤ b) := inferInstanceAs (Decidable (a.rank ≤ b.rank))

abbrev Path := List String

/-! ## The base directory -/

/-- Keys with their modes, shortest first; `[]` is the key `.`. -/
abbrev Table := List (Path × Mode)

/-- The mode of the last key that is the path or one of its ancestors. -/
def modeAt (t : Table) (p : Path) : Mode :=
  match t.reverse.find? (fun e => e.1.isPrefixOf p) with
  | some e => e.2
  | none => .rw

/-- The paths where the mode of either table changes. -/
def keys (a b : Table) : List Path := [] :: (a.map (·.1) ++ b.map (·.1))

def tableWithin (a b : Table) : Bool :=
  (keys a b).all fun p => decide (modeAt a p ≤ modeAt b p)

/-! ## Volumes -/

inductive Source
  | host (p : Path)
  /-- Relative to the base directory. -/
  | base (p : Path)
  | named (n : String)
  deriving DecidableEq, Repr

def Source.covers : Source → Source → Bool
  | .host k, .host p => k.isPrefixOf p
  | .named k, .named n => k == n
  | _, _ => false

structure Volume where
  source : Source
  mode : Mode
  deriving DecidableEq, Repr

def sockets : List String := ["docker.sock", "podman.sock", "containerd.sock", "buildkitd.sock"]

def sensitive : List Path :=
  [["var", "run", "docker.sock"], ["run", "docker.sock"],
   ["var", "run", "containerd"], ["run", "containerd"],
   ["var", "run", "podman"], ["run", "podman"],
   ["var", "lib", "docker"], ["var", "lib", "containerd"], ["var", "lib", "containers"],
   ["etc"], ["root"], ["boot"]]

def isSocket (p : Path) : Bool :=
  match p.getLast? with
  | some c => sockets.contains c
  | none => false

def isUid (c : String) : Bool := !c.isEmpty && c.toList.all fun d => '0' ≤ d && d ≤ '9'

def isRootless (p : Path) : Bool :=
  let p := match p with
    | "var" :: rest => rest
    | p => p
  match p with
  | ["run", "user"] => true
  | "run" :: "user" :: uid :: _ => isUid uid
  | _ => false

/-- Whether mounting it gives a container what the host has. -/
def Source.hostEquivalent : Source → Bool
  | .named _ => false
  | .base p => p.head? == some ".." || isSocket p
  | .host p =>
    p.isEmpty
      || [["proc"], ["sys"], ["dev"]].any (·.isPrefixOf p)
      || sensitive.any (fun a => a.isPrefixOf p || p.isPrefixOf a)
      || isRootless p
      || isSocket p

/-! ## The network -/

abbrev Domain := List String

inductive Host
  | name (n : Domain)
  /-- `*.d`. -/
  | wildcard (d : Domain)
  | address (a : String)
  deriving DecidableEq, Repr

structure Entry where
  host : Host
  port : Nat
  deriving DecidableEq, Repr

/-- Whether a name is under a domain, and not the domain itself. -/
def isUnder (n d : Domain) : Bool := d.isSuffixOf n && n != d

def Host.covers : Host → Host → Bool
  | .wildcard d, .name n => isUnder n d
  | .wildcard d, .wildcard n => n == d || isUnder n d
  | a, b => a == b

def Entry.covers (a b : Entry) : Bool := a.port == b.port && a.host.covers b.host

inductive NetClass | none | default | host
  deriving DecidableEq, Repr

def NetClass.rank : NetClass → Nat
  | .none => 0 | .default => 1 | .host => 2

instance : LE NetClass := ⟨fun a b => a.rank ≤ b.rank⟩
instance (a b : NetClass) : Decidable (a ≤ b) := inferInstanceAs (Decidable (a.rank ≤ b.rank))

inductive NetReach
  | cls (c : NetClass)
  | egress (es : List Entry)
  deriving Repr

/-! ## Published ports -/

/-- An address, and the first and the last port; none for any port in a
constraint, and for one the engine chooses in a use. -/
structure Listen where
  address : String
  ports : Option (Nat × Nat)
  deriving DecidableEq, Repr

def Listen.admits (e u : Listen) : Bool :=
  e.address == u.address &&
    match e.ports, u.ports with
    | none, _ => true
    | some (lo, hi), some (a, b) => decide (lo ≤ a) && decide (b ≤ hi)
    | some _, none => false

/-! ## Uses and constraints -/

inductive Profile | local | container
  deriving DecidableEq, Repr

/-- What a container is given; none where an option is computed. -/
structure Reach where
  files : Option Table
  volumes : Option (List Volume)
  network : Option NetReach
  published : Option (List Listen)
  deriving Repr

inductive Access
  | host
  | container (r : Reach)
  deriving Repr

/-- What a container reaches: the host, when a volume gives it that. -/
def Reach.access (r : Reach) : Access :=
  if (r.volumes.getD []).any (·.source.hostEquivalent) then .host else .container r

inductive Bound (α : Type)
  | any
  | listed (l : List α)
  deriving DecidableEq, Repr

inductive NetBound
  | cls (c : NetClass)
  | egress (es : List Entry)
  deriving DecidableEq, Repr

/-- `secrets`: the names, none of them for `false`. -/
inductive SecretBound
  | none
  | named (ns : List String)
  deriving DecidableEq, Repr

structure Constraint where
  files : Option Table := none
  volumes : Option (Bound Volume) := none
  outbound : Option NetBound := none
  inbound : Option (Bound Listen) := none
  secrets : Option SecretBound := none
  runs : Option (List Profile) := none
  deriving Repr

/-! ## Whether a use is within a constraint -/

inductive Verdict | fits | exceeds | unproven
  deriving DecidableEq, Repr

def component {β τ : Type} (admits : β → τ → Bool) : Option β → Option τ → Verdict
  | none, _ => .fits
  | some _, none => .unproven
  | some b, some t => if admits b t then .fits else .exceeds

def listAdmits {α β : Type} (covers : α → β → Bool) (l : List α) (us : List β) : Bool :=
  us.all fun u => l.any fun k => covers k u

def volumeAdmits (k v : Volume) : Bool := k.source.covers v.source && decide (v.mode ≤ k.mode)

def boundAdmits {α : Type} (covers : α → α → Bool) : Bound α → List α → Bool
  | .any, _ => true
  | .listed l, us => listAdmits covers l us

def netAdmits : NetBound → NetReach → Bool
  | .cls most, .cls c => decide (c ≤ most)
  | .egress _, .cls c => c == .none
  | .cls most, .egress es => es.isEmpty || most != .none
  | .egress l, .egress es => listAdmits Entry.covers l es

def admitsProfile (c : Constraint) (p : Profile) : Bool :=
  match c.runs with
  | none => true
  | some ps => ps.contains p

def refusedWhenGiven {β : Type} : Option β → Verdict
  | none => .fits
  | some _ => .exceeds

def runsVerdict (c : Constraint) (p : Profile) : Verdict :=
  if admitsProfile c p then .fits else .exceeds

/-- What is found of `files`, `volumes`, `outbound`, `inbound` and `runs`. -/
def check (c : Constraint) : Access → List Verdict
  | .host =>
    [refusedWhenGiven c.files, refusedWhenGiven c.volumes, refusedWhenGiven c.outbound,
     refusedWhenGiven c.inbound, runsVerdict c .local]
  | .container r =>
    [component (fun b t => tableWithin t b) c.files r.files,
     component (boundAdmits volumeAdmits) c.volumes r.volumes,
     component netAdmits c.outbound r.network,
     component (boundAdmits Listen.admits) c.inbound r.published,
     runsVerdict c .container]

def within (c : Constraint) (a : Access) : Bool := (check c a).all (· == .fits)

/-- A secret that reaches a use: whether in `env`, and the name it is bound
to, if any. -/
structure Secret where
  inEnv : Bool
  name : Option String
  deriving DecidableEq, Repr

def admitsSecret (c : Constraint) (s : Secret) : Bool :=
  match c.secrets with
  | none => true
  | some .none => false
  | some (.named ns) => s.inEnv && match s.name with
    | some n => ns.contains n
    | none => false

/-! ## Whether a constraint implies another -/

def admitsHost (c : Constraint) : Bool :=
  c.files.isNone && c.volumes.isNone && c.outbound.isNone && c.inbound.isNone
    && admitsProfile c .local

def admitsContainer (c : Constraint) : Bool := admitsProfile c .container

def admitsNothing (cs : List Constraint) : Bool := !cs.all admitsHost && !cs.all admitsContainer

/-! A component that only the second bounds is not implied, whatever the bound
admits: the option of a use that the first admits may be computed. -/

def boundImplies {α : Type} (covers : α → α → Bool) :
    Option (Bound α) → Option (Bound α) → Bool
  | _, none => true
  | none, some _ => false
  | some _, some .any => true
  | some .any, some (.listed _) => false
  | some (.listed a), some (.listed b) => listAdmits covers b a

def outboundImplies : Option NetBound → Option NetBound → Bool
  | _, none => true
  | none, some _ => false
  | some (.cls .none), some _ => true
  | some (.egress []), some _ => true
  | some (.cls a), some (.cls b) => decide (a ≤ b)
  | some (.egress _), some (.cls b) => decide (NetClass.default ≤ b)
  | some (.cls _), some (.egress _) => false
  | some (.egress a), some (.egress b) => listAdmits Entry.covers b a

def filesImply : Option Table → Option Table → Bool
  | _, none => true
  | none, some _ => false
  | some a, some b => tableWithin a b

def secretsImply : Option SecretBound → Option SecretBound → Bool
  | _, none => true
  | some .none, some _ => true
  | none, some _ => false
  | some (.named _), some .none => false
  | some (.named a), some (.named b) => a.all b.contains

def containersImply (a b : Constraint) : Bool :=
  filesImply a.files b.files && boundImplies volumeAdmits a.volumes b.volumes
    && outboundImplies a.outbound b.outbound && boundImplies Listen.admits a.inbound b.inbound

def implies (a b : Constraint) : Bool :=
  admitsNothing [a]
    || secretsImply a.secrets b.secrets
      && (!admitsHost a || admitsHost b)
      && (!admitsContainer a || admitsContainer b && containersImply a b)

end Within
