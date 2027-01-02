import Within.Meaning

/-!
# Nothing is admitted that should not be

`within_permits`: what a use within a constraint can do, the constraint
permits. `implies_sound`: when one constraint implies another, every use
within the first is within the second.
-/

namespace Within

theorem listAdmits_iff {α β : Type} (covers : α → β → Bool) (l : List α) (us : List β) :
    listAdmits covers l us = true ↔ ∀ u ∈ us, ∃ k ∈ l, covers k u = true := by
  simp [listAdmits]

theorem component_fits {β τ : Type} {admits : β → τ → Bool} {b : Option β} {t : τ} :
    component admits b (some t) = .fits ↔ ∀ b', b = some b' → admits b' t = true := by
  cases b with
  | none => simp [component]
  | some b => by_cases h : admits b t <;> simp [component, h]

theorem within_container {c : Constraint} {f : Table} {v : List Volume} {n : NetReach}
    {p : List Listen} :
    within c (.container ⟨some f, some v, some n, some p⟩) = true ↔
      (∀ t, c.files = some t → tableWithin f t = true)
      ∧ (∀ b, c.volumes = some b → boundAdmits volumeAdmits b v = true)
      ∧ (∀ b, c.outbound = some b → netAdmits b n = true)
      ∧ (∀ b, c.inbound = some b → boundAdmits Listen.admits b p = true)
      ∧ admitsContainer c = true := by
  simp only [within, check, List.all_cons, List.all_nil, Bool.and_true, Bool.and_eq_true,
    beq_iff_eq, component_fits, runsVerdict, admitsContainer]
  simp

theorem within_reach {c : Constraint} {r : Reach} :
    within c (.container r) = true ↔
      component (fun b t => tableWithin t b) c.files r.files = .fits
      ∧ component (boundAdmits volumeAdmits) c.volumes r.volumes = .fits
      ∧ component netAdmits c.outbound r.network = .fits
      ∧ component (boundAdmits Listen.admits) c.inbound r.published = .fits
      ∧ admitsContainer c = true := by
  simp only [within, check, List.all_cons, List.all_nil, Bool.and_true, Bool.and_eq_true,
    beq_iff_eq, runsVerdict, admitsContainer]
  simp

theorem within_host {c : Constraint} : within c .host = true ↔ admitsHost c = true := by
  cases hf : c.files <;> cases hv : c.volumes <;> cases ho : c.outbound <;> cases hi : c.inbound <;>
    simp [within, check, admitsHost, refusedWhenGiven, runsVerdict, *]

theorem Mode.le_trans {a b c : Mode} (h : a ≤ b) (h' : b ≤ c) : a ≤ c := Nat.le_trans h h'
theorem Mode.le_refl (a : Mode) : a ≤ a := Nat.le_refl _

/-! ## One entry and another -/

theorem volume_gives {k v : Volume} (h : volumeAdmits k v = true) {act : Action}
    (hv : v.gives act) : k.gives act := by
  simp only [volumeAdmits, Bool.and_eq_true, decide_eq_true_eq] at h
  obtain ⟨hs, hm⟩ := h
  cases act <;> simp only [Volume.gives] at hv ⊢
  · obtain ⟨⟨q, hq, hp⟩, hle⟩ := hv
    rw [hq] at hs
    cases hk : k.source <;> simp [hk, Source.covers] at hs
    exact ⟨⟨_, rfl, hs.trans hp⟩, Mode.le_trans hle hm⟩
  · obtain ⟨hn, hle⟩ := hv
    rw [hn] at hs
    cases hk : k.source <;> simp [hk, Source.covers] at hs
    exact ⟨by rw [hs], Mode.le_trans hle hm⟩

theorem listen_opens {e u : Listen} (h : e.admits u = true) {a : String} {port : Nat}
    (hu : u.opens a port) : e.opens a port := by
  simp only [Listen.admits, Bool.and_eq_true, beq_iff_eq] at h
  obtain ⟨ha, hp⟩ := h
  refine ⟨ha.trans hu.1, fun lo hi he => ?_⟩
  rw [he] at hp
  cases hq : u.ports with
  | none => simp [hq] at hp
  | some r =>
    obtain ⟨x, y⟩ := r
    simp [hq] at hp
    have := hu.2 x y hq
    omega

/-- What a use within a constraint can do, the constraint permits: every
path, host and port of it, and not only those that are listed. -/
theorem within_permits {c : Constraint} {f : Table} {v : List Volume} {n : NetReach}
    {p : List Listen} (h : within c (.container ⟨some f, some v, some n, some p⟩) = true)
    (act : Action) (does : Does f v n p act) : Permits c act := by
  obtain ⟨hf, hv, hn, hp, -⟩ := within_container.1 h
  have volumes : ∀ act, (∃ x ∈ v, x.gives act) → ∀ l, c.volumes = some (.listed l) →
      ∃ k ∈ l, k.gives act := by
    rintro act ⟨x, hx, hg⟩ l hl
    obtain ⟨k, hk, hc⟩ := (listAdmits_iff _ _ _).1 (hv _ hl) x hx
    exact ⟨k, hk, volume_gives hc hg⟩
  cases act with
  | file q m =>
    intro t ht
    exact Mode.le_trans does ((tableWithin_iff _ _).1 (hf t ht) q)
  | hostPath q m => exact volumes _ does
  | namedVolume q m => exact volumes _ does
  | connect t port =>
    simp only [Permits]
    cases ho : c.outbound with
    | none => trivial
    | some b =>
      have hb := hn b ho
      cases b with
      | cls most =>
        cases n with
        | cls k =>
          simp only [Does] at does
          simp only [netAdmits, decide_eq_true_eq] at hb
          cases k <;> cases most <;> first | (simp at does; done) | (simp; done) | exact absurd hb (by decide)
        | egress es =>
          obtain ⟨e, he, -⟩ := does
          cases es <;> simp_all [netAdmits]
      | egress l =>
        cases n with
        | cls k => simp_all [netAdmits, Does]
        | egress es =>
          obtain ⟨e, he, hs⟩ := does
          obtain ⟨k, hk, hc⟩ := (listAdmits_iff _ _ _).1 hb e he
          exact ⟨k, hk, Entry.covers_sound hc hs⟩
  | hostNetwork =>
    simp only [Permits]
    cases ho : c.outbound with
    | none => trivial
    | some b =>
      have hb := hn b ho
      cases n with
      | egress es => exact absurd does (by simp [Does])
      | cls k =>
        simp only [Does] at does
        subst does
        cases b with
        | egress l => simp [netAdmits] at hb
        | cls most =>
          simp only [netAdmits, decide_eq_true_eq] at hb
          cases most <;> first | rfl | exact absurd hb (by decide)
  | listen a port =>
    obtain ⟨x, hx, hg⟩ := does
    intro l hl
    obtain ⟨k, hk, hc⟩ := (listAdmits_iff _ _ _).1 (hp _ hl) x hx
    exact ⟨k, hk, listen_opens hc hg⟩

/-! ## Transitivity -/

theorem listAdmits_trans {α : Type} {covers : α → α → Bool}
    (trans : ∀ x y z, covers x y = true → covers y z = true → covers x z = true)
    {a b us : List α} (h : listAdmits covers b a = true) (h' : listAdmits covers a us = true) :
    listAdmits covers b us = true := by
  rw [listAdmits_iff] at *
  intro u hu
  obtain ⟨k, hk, hku⟩ := h' u hu
  obtain ⟨j, hj, hjk⟩ := h k hk
  exact ⟨j, hj, trans _ _ _ hjk hku⟩

theorem volumeAdmits_trans (x y z : Volume) (h : volumeAdmits x y = true)
    (h' : volumeAdmits y z = true) : volumeAdmits x z = true := by
  simp only [volumeAdmits, Bool.and_eq_true, decide_eq_true_eq] at *
  obtain ⟨h1, hm⟩ := h
  obtain ⟨h2, hm'⟩ := h'
  refine ⟨?_, Mode.le_trans hm' hm⟩
  cases hx : x.source <;> cases hy : y.source <;> cases hz : z.source <;>
    simp_all [Source.covers]
  exact h1.trans h2

theorem listen_trans (x y z : Listen) (h : x.admits y = true) (h' : y.admits z = true) :
    x.admits z = true := by
  simp only [Listen.admits, Bool.and_eq_true, beq_iff_eq] at *
  refine ⟨h.1.trans h'.1, ?_⟩
  have h1 := h.2
  have h2 := h'.2
  cases hx : x.ports <;> cases hy : y.ports <;> cases hz : z.ports <;> simp_all
  omega

theorem covers_trans (x y z : Entry) (h : x.covers y = true) (h' : y.covers z = true) :
    x.covers z = true := by
  simp only [Entry.covers, Bool.and_eq_true, beq_iff_eq] at *
  refine ⟨h.1.trans h'.1, ?_⟩
  rw [Host.covers_iff] at *
  exact fun t ht => h.2 t (h'.2 t ht)

theorem bound_trans {α : Type} {covers : α → α → Bool}
    (trans : ∀ x y z, covers x y = true → covers y z = true → covers x z = true)
    {a b : Option (Bound α)} {us : List α} (h : boundImplies covers a b = true)
    (ha : ∀ x, a = some x → boundAdmits covers x us = true) :
    ∀ x, b = some x → boundAdmits covers x us = true := by
  rintro x rfl
  cases x with
  | any => rfl
  | listed l =>
    cases a with
    | none => simp [boundImplies] at h
    | some y =>
      cases y with
      | any => simp [boundImplies] at h
      | listed m => exact listAdmits_trans trans h (ha _ rfl)

theorem net_trans {a b : Option NetBound} {n : NetReach} (h : outboundImplies a b = true)
    (ha : ∀ x, a = some x → netAdmits x n = true) : ∀ x, b = some x → netAdmits x n = true := by
  rintro y rfl
  cases a with
  | none => simp [outboundImplies] at h
  | some x =>
    have hx := ha x rfl
    cases x with
    | cls c =>
      cases y with
      | cls d =>
        cases n with
        | cls k => cases c <;> cases d <;> cases k <;> revert h hx <;> decide
        | egress es =>
          cases es with
          | nil => simp [netAdmits]
          | cons e es => cases c <;> cases d <;> simp_all [netAdmits, outboundImplies] <;> exact absurd h (by decide)
      | egress l =>
        cases c <;> simp [outboundImplies] at h
        cases n with
        | cls k => cases k <;> simp [netAdmits] at hx ⊢ <;> exact absurd hx (by decide)
        | egress es => cases es <;> simp_all [netAdmits, listAdmits]
    | egress l =>
      cases n with
      | cls k =>
        have : k = .none := by simpa [netAdmits] using hx
        subst this
        cases y with
        | egress => rfl
        | cls d => cases d <;> decide
      | egress es =>
        cases l with
        | nil =>
          cases es with
          | nil => cases y <;> simp [netAdmits, listAdmits]
          | cons => simp [netAdmits, listAdmits] at hx
        | cons e l =>
          cases y with
          | egress m => exact listAdmits_trans covers_trans h hx
          | cls d =>
            cases d <;> simp [netAdmits]
            simp only [outboundImplies, decide_eq_true_eq] at h
            exact absurd h (by decide)

/-! ## Implication -/

/-- From a component within one bound to the same within another: where it is
known by what the bounds admit, and where it is not because neither bounds it. -/
theorem component_trans {β τ : Type} {admits : β → τ → Bool} {a b : Option β} {t : Option τ}
    (bounded : a = none → b = none)
    (h : ∀ t, (∀ x, a = some x → admits x t = true) → ∀ y, b = some y → admits y t = true)
    (ha : component admits a t = .fits) : component admits b t = .fits := by
  cases t with
  | none =>
    cases a with
    | none => simp [bounded rfl, component]
    | some x => simp [component] at ha
  | some t => exact component_fits.2 (h t (component_fits.1 ha))

/-- A use, with the secrets that reach it, is within a constraint. -/
def Fits (c : Constraint) (a : Access) (secrets : List Secret) : Prop :=
  within c a = true ∧ ∀ s ∈ secrets, admitsSecret c s = true

theorem within_profile {c : Constraint} {a : Access} (h : within c a = true) :
    admitsHost c = true ∨ admitsContainer c = true := by
  cases a with
  | host => exact .inl (within_host.1 h)
  | container r =>
    right
    simp only [within, check, List.all_cons, List.all_nil, Bool.and_true, Bool.and_eq_true,
      beq_iff_eq, runsVerdict] at h
    simpa [admitsContainer] using h.2.2.2.2

theorem secrets_sound {a b : Constraint} (h : secretsImply a.secrets b.secrets = true) {s : Secret}
    (ha : admitsSecret a s = true) : admitsSecret b s = true := by
  unfold admitsSecret at *
  cases hb : b.secrets with
  | none => rfl
  | some y =>
    cases hx : a.secrets with
    | none => simp [hx, hb, secretsImply] at h
    | some x =>
      cases x with
      | none => simp [hx] at ha
      | named ns =>
        cases y with
        | none => simp [hx, hb, secretsImply] at h
        | named ms =>
          cases hn : s.name <;> simp_all [secretsImply]

/-- When a constraint implies another, every use within it is within the
other, and is shown to be, whichever of its run options are computed. -/
theorem implies_sound {a b : Constraint} (h : implies a b = true) {u : Access}
    {secrets : List Secret} (ha : Fits a u secrets) : Fits b u secrets := by
  have some_profile := within_profile ha.1
  simp only [implies, admitsNothing, List.all_cons, List.all_nil, Bool.and_true, Bool.or_eq_true,
    Bool.and_eq_true, Bool.not_eq_true'] at h
  rcases h with ⟨h1, h2⟩ | ⟨⟨hs, hh⟩, hc⟩
  · simp [h1, h2] at some_profile
  refine ⟨?_, fun s m => secrets_sound hs (ha.2 s m)⟩
  cases u with
  | host =>
    rw [within_host]
    rcases hh with hh | hh
    · simp [within_host.1 ha.1] at hh
    · exact hh
  | container r =>
    obtain ⟨hf, hv, hn, hp, hr⟩ := within_reach.1 ha.1
    rcases hc with hc | ⟨hb, hc⟩
    · simp [hr] at hc
    simp only [containersImply, Bool.and_eq_true] at hc
    obtain ⟨⟨⟨cf, cv⟩, co⟩, ci⟩ := hc
    refine within_reach.2 ⟨component_trans ?_ ?_ hf,
      component_trans ?_ (fun _ => bound_trans volumeAdmits_trans cv) hv,
      component_trans ?_ (fun _ => net_trans co) hn,
      component_trans ?_ (fun _ => bound_trans listen_trans ci) hp, hb⟩
    · intro h; cases hb : b.files <;> simp_all [filesImply]
    · intro t ht y hy
      cases hx : a.files with
      | none => simp [filesImply, hx, hy] at cf
      | some x =>
        simp only [filesImply, hx, hy] at cf
        have hx := ht x hx
        rw [tableWithin_iff] at cf hx ⊢
        exact fun q => Mode.le_trans (hx q) (cf q)
    · intro h; cases hb : b.volumes <;> simp_all [boundImplies]
    · intro h; cases hb : b.outbound <;> simp_all [outboundImplies]
    · intro h; cases hb : b.inbound <;> simp_all [boundImplies]

end Within
