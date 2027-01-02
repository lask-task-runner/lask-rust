import Within.Model

/-!
# What the decisions mean

What a use can do, what a constraint permits, and a proof for each comparison
that it speaks of all paths, hosts and ports, though it looks only at what is
listed.
-/

namespace Within

/-! ## Paths -/

theorem find_narrower {α : Type} {f g : α → Bool} (h : ∀ x, g x → f x) :
    ∀ {l : List α} {e : α}, l.find? f = some e → g e → l.find? g = some e
  | [], _, hf, _ => by simp at hf
  | x :: l, e, hf, hg => by
    by_cases hx : f x
    · simp [hx] at hf
      subst hf
      simp [hg]
    · have hgx : g x = false := by
        cases hg' : g x
        · rfl
        · exact absurd (h x hg') hx
      simp [hx] at hf
      simp only [List.find?_cons, hgx]
      exact find_narrower h (by simpa using hf) hg

theorem find_none_narrower {α : Type} {f g : α → Bool} (h : ∀ x, g x → f x) {l : List α}
    (hf : l.find? f = none) : l.find? g = none := by
  simp only [List.find?_eq_none] at *
  exact fun x hx hg => hf x hx (h x hg)

theorem holds_above {k p : Path} (h : k <+: p) :
    ∀ e : Path × Mode, e.1.isPrefixOf k → e.1.isPrefixOf p := by
  intro e he
  simp only [List.isPrefixOf_iff_prefix] at *
  exact he.trans h

/-- The mode of a path is that of any path between it and the key that
decides. -/
theorem modeAt_at_key {t : Table} {p k : Path} (hk : k <+: p)
    (h : ∀ e, t.reverse.find? (fun e => e.1.isPrefixOf p) = some e → e.1 <+: k) :
    modeAt t k = modeAt t p := by
  unfold modeAt
  cases hf : t.reverse.find? (fun e => e.1.isPrefixOf p) with
  | none => rw [find_none_narrower (holds_above hk) hf]
  | some e =>
    rw [find_narrower (holds_above hk) hf (by simpa [List.isPrefixOf_iff_prefix] using h e hf)]

/-- Modes change only at keys, so to compare two tables there is to compare
them at every path. -/
theorem tableWithin_iff (a b : Table) :
    tableWithin a b = true ↔ ∀ p, modeAt a p ≤ modeAt b p := by
  constructor
  · intro h p
    simp only [tableWithin, List.all_eq_true, decide_eq_true_eq] at h
    -- The longer of the two deciding keys, where both modes are those of `p`.
    have key : ∃ k ∈ keys a b, modeAt a k = modeAt a p ∧ modeAt b k = modeAt b p := by
      cases ha : a.reverse.find? (fun e => e.1.isPrefixOf p) with
      | none =>
        cases hb : b.reverse.find? (fun e => e.1.isPrefixOf p) with
        | none =>
          exact ⟨[], by simp [keys], modeAt_at_key (List.nil_prefix) (by simp [ha]),
            modeAt_at_key (List.nil_prefix) (by simp [hb])⟩
        | some f =>
          have hf := List.find?_some hb
          have mf := List.mem_of_find?_eq_some hb
          simp only [List.isPrefixOf_iff_prefix] at hf
          refine ⟨f.1, ?_, modeAt_at_key hf (by simp [ha]), modeAt_at_key hf ?_⟩
          · simp only [keys, List.mem_cons, List.mem_append, List.mem_map]
            exact .inr (.inr ⟨f, by simpa using mf, rfl⟩)
          · intro e he; rw [hb] at he; cases he; exact List.prefix_refl _
      | some e =>
        have he := List.find?_some ha
        have me := List.mem_of_find?_eq_some ha
        simp only [List.isPrefixOf_iff_prefix] at he
        have inA : e.1 ∈ keys a b := by
          simp only [keys, List.mem_cons, List.mem_append, List.mem_map]
          exact .inr (.inl ⟨e, by simpa using me, rfl⟩)
        cases hb : b.reverse.find? (fun e => e.1.isPrefixOf p) with
        | none =>
          refine ⟨e.1, inA, modeAt_at_key he ?_, modeAt_at_key he (by simp [hb])⟩
          intro x hx; rw [ha] at hx; cases hx; exact List.prefix_refl _
        | some f =>
          have hf := List.find?_some hb
          have mf := List.mem_of_find?_eq_some hb
          simp only [List.isPrefixOf_iff_prefix] at hf
          have inB : f.1 ∈ keys a b := by
            simp only [keys, List.mem_cons, List.mem_append, List.mem_map]
            exact .inr (.inr ⟨f, by simpa using mf, rfl⟩)
          rcases Nat.le_total e.1.length f.1.length with hl | hl
          · refine ⟨f.1, inB, modeAt_at_key hf ?_, modeAt_at_key hf ?_⟩
            · intro x hx; rw [ha] at hx; cases hx
              exact List.prefix_of_prefix_length_le he hf hl
            · intro x hx; rw [hb] at hx; cases hx; exact List.prefix_refl _
          · refine ⟨e.1, inA, modeAt_at_key he ?_, modeAt_at_key he ?_⟩
            · intro x hx; rw [ha] at hx; cases hx; exact List.prefix_refl _
            · intro x hx; rw [hb] at hx; cases hx
              exact List.prefix_of_prefix_length_le hf he hl
    obtain ⟨k, hk, h1, h2⟩ := key
    rw [← h1, ← h2]
    exact h k hk
  · intro h
    simp only [tableWithin, List.all_eq_true, decide_eq_true_eq]
    exact fun p _ => h p

/-! ## Hosts -/

/-- What a connection is made to. -/
inductive Target
  | name (n : Domain)
  | address (a : String)

/-- The targets an entry stands for: `*.d` is every name under `d`, at any
depth, and not `d`. -/
def Host.stands : Host → Target → Prop
  | .name m, .name n => n = m
  | .wildcard d, .name n => ∃ pre, pre ≠ [] ∧ n = pre ++ d
  | .address a, .address b => a = b
  | _, _ => False

def Entry.stands (e : Entry) (t : Target) (port : Nat) : Prop := e.port = port ∧ e.host.stands t

theorem isUnder_iff (n d : Domain) : isUnder n d = true ↔ ∃ pre, pre ≠ [] ∧ n = pre ++ d := by
  simp only [isUnder, Bool.and_eq_true, List.isSuffixOf_iff_suffix, bne_iff_ne]
  constructor
  · rintro ⟨⟨pre, rfl⟩, hne⟩
    exact ⟨pre, by rintro rfl; simp at hne, rfl⟩
  · rintro ⟨pre, hp, rfl⟩
    refine ⟨⟨pre, rfl⟩, fun h => hp ?_⟩
    have := congrArg List.length h
    simp at this
    exact this

/-- One host entry covers another exactly when it stands for every target the
other does. -/
theorem Host.covers_iff (a b : Host) :
    a.covers b = true ↔ ∀ t, b.stands t → a.stands t := by
  constructor
  · intro h t ht
    cases a <;> cases b <;> simp_all [Host.covers, isUnder_iff]
    case wildcard.name d n =>
      cases t <;> simp_all [Host.stands]
    case wildcard.wildcard d n =>
      cases t with
      | address => simp [Host.stands] at ht
      | name m =>
        obtain ⟨pre, hp, rfl⟩ := ht
        rcases h with rfl | ⟨mid, hm, rfl⟩
        · exact ⟨pre, hp, rfl⟩
        · exact ⟨pre ++ mid, by simp [hp], by simp⟩
  · intro h
    cases a with
    | name n =>
      cases b with
      | name m => have := h (.name m) rfl; simp_all [Host.covers, Host.stands]
      | wildcard d =>
        have h1 := h (.name ("x" :: d)) ⟨["x"], by simp, rfl⟩
        have h2 := h (.name ("y" :: d)) ⟨["y"], by simp, rfl⟩
        simp only [Host.stands] at h1 h2
        rw [← h1] at h2
        simp at h2
      | address x => have := h (.address x) rfl; simp [Host.stands] at this
    | wildcard d =>
      cases b with
      | name m =>
        have := h (.name m) rfl
        simpa [Host.covers, isUnder_iff, Host.stands] using this
      | wildcard e =>
        obtain ⟨pre, hp, heq⟩ := h (.name ("x" :: e)) ⟨["x"], by simp, rfl⟩
        simp only [Host.covers, Bool.or_eq_true, beq_iff_eq, isUnder_iff]
        cases pre with
        | nil => exact absurd rfl hp
        | cons x rest =>
          simp only [List.cons_append, List.cons.injEq] at heq
          cases rest with
          | nil => exact .inl (by simpa using heq.2)
          | cons y ys => exact .inr ⟨y :: ys, by simp, heq.2⟩
      | address x => have := h (.address x) rfl; simp [Host.stands] at this
    | address x =>
      cases b with
      | name m => have := h (.name m) rfl; simp [Host.stands] at this
      | wildcard d =>
        have := h (.name ("x" :: d)) ⟨["x"], by simp, rfl⟩
        simp [Host.stands] at this
      | address y => have := h (.address y) rfl; simp_all [Host.covers, Host.stands]

theorem Entry.covers_sound {a b : Entry} (h : a.covers b = true) {t : Target} {port : Nat}
    (hb : b.stands t port) : a.stands t port := by
  simp only [Entry.covers, Bool.and_eq_true, beq_iff_eq] at h
  exact ⟨h.1.trans hb.1, (Host.covers_iff _ _).1 h.2 t hb.2⟩

/-! ## What a use does, and what a constraint permits -/

inductive Action
  /-- To have a path of the base directory with a mode. -/
  | file (p : Path) (m : Mode)
  /-- To have a path of the host with a mode. -/
  | hostPath (p : Path) (m : Mode)
  | namedVolume (n : String) (m : Mode)
  | connect (t : Target) (port : Nat)
  /-- To be in the network of the host. -/
  | hostNetwork
  | listen (address : String) (port : Nat)

def Volume.gives (v : Volume) : Action → Prop
  | .hostPath p m => (∃ k, v.source = .host k ∧ k <+: p) ∧ m ≤ v.mode
  | .namedVolume n m => v.source = .named n ∧ m ≤ v.mode
  | _ => False

/-- Ports the engine chooses may be any. -/
def Listen.opens (l : Listen) (address : String) (port : Nat) : Prop :=
  l.address = address ∧ ∀ lo hi, l.ports = some (lo, hi) → lo ≤ port ∧ port ≤ hi

/-- What a container can do with what it is given, all of it known. -/
def Does (files : Table) (volumes : List Volume) (network : NetReach) (published : List Listen) :
    Action → Prop
  | .file p m => m ≤ modeAt files p
  | .hostPath p m => ∃ v ∈ volumes, v.gives (.hostPath p m)
  | .namedVolume n m => ∃ v ∈ volumes, v.gives (.namedVolume n m)
  | .connect t port => match network with
    | .cls c => c ≠ .none
    | .egress es => ∃ e ∈ es, e.stands t port
  | .hostNetwork => match network with
    | .cls c => c = .host
    | .egress _ => False
  | .listen a port => ∃ l ∈ published, l.opens a port

def Permits (c : Constraint) : Action → Prop
  | .file p m => ∀ t, c.files = some t → m ≤ modeAt t p
  | .hostPath p m => ∀ l, c.volumes = some (.listed l) → ∃ v ∈ l, v.gives (.hostPath p m)
  | .namedVolume n m => ∀ l, c.volumes = some (.listed l) → ∃ v ∈ l, v.gives (.namedVolume n m)
  | .connect t port => match c.outbound with
    | none => True
    | some (.cls c) => c ≠ .none
    | some (.egress es) => ∃ e ∈ es, e.stands t port
  | .hostNetwork => match c.outbound with
    | none => True
    | some (.cls c) => c = .host
    | some (.egress _) => False
  | .listen a port => ∀ l, c.inbound = some (.listed l) → ∃ e ∈ l, e.opens a port

end Within
