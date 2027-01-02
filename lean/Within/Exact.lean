import Within.Sound

/-!
# When nothing is implied, something shows it

`implies_exact`: for constraints that are `Plain`, one that does not imply
another admits a use that the other refuses. The examples after it are what
`Plain` leaves out, and are true of `lask check` too.
-/

namespace Within

/-- A use that can be: a container whose volumes do not give it the host,
since one with such a volume is `Access.host`. -/
def Access.real : Access → Prop
  | .host => True
  | .container r =>
    (∀ vs, r.volumes = some vs → ∀ v ∈ vs, v.source.hostEquivalent = false ∧ v.mode ≠ .none)
    ∧ (∀ ps, r.published = some ps → ∀ l ∈ ps, ∀ lo hi, l.ports = some (lo, hi) → lo ≤ hi)

structure Plain (c : Constraint) : Prop where
  /-- No key of `volumes` is a path that gives the host. -/
  volumes : ∀ l, c.volumes = some (.listed l) →
    ∀ v ∈ l, v.source.hostEquivalent = false ∧ v.mode ≠ .none
  /-- Ranges are in order, as they are read. -/
  ranges : ∀ l, c.inbound = some (.listed l) →
    ∀ e ∈ l, ∀ lo hi, e.ports = some (lo, hi) → lo ≤ hi
  /-- Not every address there is, is listed. -/
  addresses : ∀ l, c.inbound = some (.listed l) → ∃ a, ∀ e ∈ l, e.address ≠ a
  /-- `outbound` is not written for the network of the host. -/
  outbound : c.outbound ≠ some (.cls .host)
  /-- `secrets` is not the empty array. -/
  secrets : c.secrets ≠ some (.named [])

/-- A container that reaches nothing. -/
def bareFiles : Table := [([], .none)]

theorem bare_within (t : Table) : tableWithin bareFiles t = true := by
  rw [tableWithin_iff]
  intro p
  have : modeAt bareFiles p = .none := by simp [modeAt, bareFiles]
  rw [this]
  exact Nat.zero_le _

theorem net_none (b : NetBound) : netAdmits b (.cls .none) = true := by
  cases b with
  | cls c => cases c <;> decide
  | egress => rfl

theorem bound_nil {α : Type} (covers : α → α → Bool) (b : Bound α) :
    boundAdmits covers b [] = true := by cases b <;> rfl

theorem listAdmits_self {α : Type} {covers : α → α → Bool} (refl : ∀ x, covers x x = true)
    (l : List α) : listAdmits covers l l = true :=
  (listAdmits_iff _ _ _).2 fun u hu => ⟨u, hu, refl u⟩

theorem Source.covers_self {s : Source} (h : ∀ p, s ≠ .base p) : s.covers s = true := by
  cases s <;> simp_all [Source.covers]

theorem Entry.covers_self (e : Entry) : e.covers e = true := by
  simp [Entry.covers, (Host.covers_iff _ _).2 (fun _ h => h)]

theorem Listen.admits_self (l : Listen) : l.admits l = true := by
  simp only [Listen.admits, beq_self_eq_true, Bool.true_and]
  cases h : l.ports with
  | none => rfl
  | some r => simp

theorem not_listAdmits {α : Type} {covers : α → α → Bool} {l us : List α}
    (h : listAdmits covers l us = false) : ∃ u ∈ us, ∀ k ∈ l, covers k u = false := by
  simpa [listAdmits] using h

/-- A use in a container that the first admits and the second does not. -/
theorem container_witness {a b : Constraint} (pa : Plain a) (pb : Plain b)
    (ha : admitsContainer a = true) (h : containersImply a b = false)
    (noBase : ∀ l, a.volumes = some (.listed l) → ∀ v ∈ l, ∀ p, v.source ≠ .base p) :
    ∃ u : Access, u.real ∧ within a u = true ∧ within b u = false := by
  have refused : ∀ {f v n p}, ¬ (within b (.container ⟨some f, some v, some n, some p⟩) = true) →
      within b (.container ⟨some f, some v, some n, some p⟩) = false := by
    intro f v n p h; simpa using h
  -- One whose option is computed, where only the second bounds it.
  have unknown : ∀ r : Reach, (Access.container r).real →
      within a (.container r) = true → within b (.container r) ≠ true →
      ∃ u : Access, u.real ∧ within a u = true ∧ within b u = false :=
    fun r real h1 h2 => ⟨_, real, h1, by simpa using h2⟩
  have bare_files : ∀ c : Constraint,
      component (fun b t => tableWithin t b) c.files (some bareFiles) = .fits :=
    fun _ => component_fits.2 fun _ _ => bare_within _
  have bare_volumes : ∀ c : Constraint,
      component (boundAdmits volumeAdmits) c.volumes (some []) = .fits :=
    fun _ => component_fits.2 fun _ _ => bound_nil _ _
  have bare_network : ∀ c : Constraint,
      component netAdmits c.outbound (some (.cls .none)) = .fits :=
    fun _ => component_fits.2 fun _ _ => net_none _
  have bare_ports : ∀ c : Constraint,
      component (boundAdmits Listen.admits) c.inbound (some []) = .fits :=
    fun _ => component_fits.2 fun _ _ => bound_nil _ _
  simp only [containersImply, Bool.and_eq_false_iff] at h
  rcases h with ((h | h) | h) | h
  · -- `files`: the table of the first itself.
    cases hb : b.files with
    | none => simp [filesImply, hb] at h
    | some t =>
      cases hx : a.files with
      | none =>
        refine unknown ⟨none, some [], some (.cls .none), some []⟩ (by simp [Access.real])
          (within_reach.2 ⟨by simp [hx, component], bare_volumes a, bare_network a, bare_ports a, ha⟩)
          fun hw => ?_
        have := (within_reach.1 hw).1
        simp [hb, component] at this
      | some s =>
        simp only [filesImply, hx, hb] at h
        refine ⟨.container ⟨some s, some [], some (.cls .none), some []⟩,
          by simp [Access.real], within_container.2 ⟨?_, fun _ _ => bound_nil _ _,
            fun _ _ => net_none _, fun _ _ => bound_nil _ _, ha⟩, refused ?_⟩
        · intro s' hs
          rw [hx] at hs; cases hs
          exact (tableWithin_iff _ _).2 fun _ => Mode.le_refl _
        · intro hw
          have := (within_container.1 hw).1 t hb
          simp [this] at h
  · -- `volumes`: one the second does not list.
    cases hx : a.volumes with
    | none =>
      refine unknown ⟨some bareFiles, none, some (.cls .none), some []⟩ (by simp [Access.real])
        (within_reach.2 ⟨bare_files a, by simp [hx, component], bare_network a, bare_ports a, ha⟩)
        fun hw => ?_
      have := (within_reach.1 hw).2.1
      cases hb : b.volumes <;> simp_all [component, boundImplies]
    | some x₀ =>
    cases hb : b.volumes with
    | none => simp [boundImplies, hb] at h
    | some y =>
      cases y with
      | any => simp [boundImplies, hx, hb] at h
      | listed l =>
        have use : ∀ v : Volume, v.source.hostEquivalent = false → v.mode ≠ .none →
            (∀ x, a.volumes = some x → boundAdmits volumeAdmits x [v] = true) →
            (∀ k ∈ l, volumeAdmits k v = false) →
            ∃ u : Access, u.real ∧ within a u = true ∧ within b u = false := by
          intro v hv hm hin hout
          refine ⟨.container ⟨some bareFiles, some [v], some (.cls .none), some []⟩,
            by simp [Access.real, hv, hm], within_container.2 ⟨fun _ _ => bare_within _, hin,
              fun _ _ => net_none _, fun _ _ => bound_nil _ _, ha⟩, refused ?_⟩
          intro hw
          obtain ⟨k, hk, hc⟩ :=
            (listAdmits_iff _ _ _).1 ((within_container.1 hw).2.1 _ hb) v (by simp)
          simp [hout k hk] at hc
        have ofBase : (∀ x, a.volumes = some x → x = .any) →
            ∃ u : Access, u.real ∧ within a u = true ∧ within b u = false := by
          intro hany
          refine use ⟨.base ["src"], .ro⟩ (by decide) (by decide) ?_ ?_
          · intro x hx; rw [hany x hx]; rfl
          · intro k _; cases hk : k.source <;> simp [volumeAdmits, Source.covers, hk]
        cases x₀ with
        | any => exact ofBase (by simp [hx])
        | listed m =>
          simp only [boundImplies, hx, hb] at h
          obtain ⟨v, hv, hout⟩ := not_listAdmits h
          obtain ⟨p1, p2⟩ := pa.volumes m hx v hv
          refine use v p1 p2 ?_ hout
          intro x hx'
          rw [hx] at hx'; cases hx'
          refine (listAdmits_iff _ _ _).2 fun u hu => ⟨v, hv, ?_⟩
          simp only [List.mem_singleton] at hu
          subst hu
          simp [volumeAdmits, Source.covers_self (noBase m hx u hv), Mode.le_refl]
  · -- `outbound`: the widest network of the first.
    have use : ∀ n : NetReach, (∀ x, a.outbound = some x → netAdmits x n = true) →
        (∃ y, b.outbound = some y ∧ netAdmits y n = false) →
        ∃ u : Access, u.real ∧ within a u = true ∧ within b u = false := by
      rintro n hin ⟨y, hy, hout⟩
      refine ⟨.container ⟨some bareFiles, some [], some n, some []⟩, by simp [Access.real],
        within_container.2 ⟨fun _ _ => bare_within _, fun _ _ => bound_nil _ _, hin,
          fun _ _ => bound_nil _ _, ha⟩, refused ?_⟩
      intro hw
      have := (within_container.1 hw).2.2.1 y hy
      simp [hout] at this
    cases hb : b.outbound with
    | none => simp [outboundImplies, hb] at h
    | some y =>
      have hy := pb.outbound
      rw [hb] at hy
      cases hx : a.outbound with
      | none =>
        refine use (.cls .host) (by simp [hx]) ⟨y, hb, ?_⟩
        cases y with
        | egress => rfl
        | cls c => cases c <;> first | rfl | simp at hy
      | some x =>
        rw [hx, hb] at h
        cases x with
        | cls c =>
          refine use (.cls c) (by simp [hx, netAdmits]; exact Nat.le_refl _) ⟨y, hb, ?_⟩
          cases c <;> cases y <;> simp_all [outboundImplies, netAdmits]
        | egress es =>
          refine use (.egress es) ?_ ⟨y, hb, ?_⟩
          · intro x hx'; rw [hx] at hx'; cases hx'
            exact listAdmits_self Entry.covers_self es
          · cases es with
            | nil => simp [outboundImplies] at h
            | cons e es =>
              cases y with
              | egress l => simpa [outboundImplies, netAdmits] using h
              | cls c =>
                cases c <;> simp_all [outboundImplies, netAdmits] <;> exact absurd h (by decide)
  · -- `inbound`: a port the second does not list.
    cases hx : a.inbound with
    | none =>
      refine unknown ⟨some bareFiles, some [], some (.cls .none), none⟩ (by simp [Access.real])
        (within_reach.2 ⟨bare_files a, bare_volumes a, bare_network a, by simp [hx, component], ha⟩)
        fun hw => ?_
      have := (within_reach.1 hw).2.2.2.1
      cases hb : b.inbound <;> simp_all [component, boundImplies]
    | some x₀ =>
    cases hb : b.inbound with
    | none => simp [boundImplies, hb] at h
    | some y =>
      cases y with
      | any => simp [boundImplies, hx, hb] at h
      | listed l =>
        have use : ∀ v : Listen, (∀ lo hi, v.ports = some (lo, hi) → lo ≤ hi) →
            (∀ x, a.inbound = some x → boundAdmits Listen.admits x [v] = true) →
            (∀ k ∈ l, k.admits v = false) →
            ∃ u : Access, u.real ∧ within a u = true ∧ within b u = false := by
          intro v hv hin hout
          refine ⟨.container ⟨some bareFiles, some [], some (.cls .none), some [v]⟩,
            ⟨by simp, ?_⟩, within_container.2 ⟨fun _ _ => bare_within _, fun _ _ => bound_nil _ _,
              fun _ _ => net_none _, hin, ha⟩, refused ?_⟩
          · intro ps hps x hx
            cases hps
            simp only [List.mem_singleton] at hx
            subst hx
            exact hv
          · intro hw
            obtain ⟨k, hk, hc⟩ :=
              (listAdmits_iff _ _ _).1 ((within_container.1 hw).2.2.2.1 _ hb) v (by simp)
            simp [hout k hk] at hc
        have ofAny : (∀ x, a.inbound = some x → x = .any) →
            ∃ u : Access, u.real ∧ within a u = true ∧ within b u = false := by
          intro hany
          obtain ⟨addr, hfresh⟩ := pb.addresses l hb
          refine use ⟨addr, none⟩ (by simp) ?_ ?_
          · intro x hx; rw [hany x hx]; rfl
          · intro k hk; simp [Listen.admits, hfresh k hk]
        cases x₀ with
        | any => exact ofAny (by simp [hx])
        | listed m =>
          simp only [boundImplies, hx, hb] at h
          obtain ⟨v, hv, hout⟩ := not_listAdmits h
          refine use v (pa.ranges m hx v hv) ?_ hout
          intro x hx'
          rw [hx] at hx'; cases hx'
          refine (listAdmits_iff _ _ _).2 fun u hu => ⟨v, hv, ?_⟩
          simp only [List.mem_singleton] at hu
          subst hu
          exact Listen.admits_self u

/-- A secret that the first admits and the second does not. -/
theorem secret_witness {a b : Constraint} (pa : Plain a)
    (h : secretsImply a.secrets b.secrets = false) :
    ∃ s, admitsSecret a s = true ∧ admitsSecret b s = false := by
  cases hb : b.secrets with
  | none => simp [secretsImply, hb] at h
  | some y =>
    cases hx : a.secrets with
    | none =>
      exact ⟨⟨false, none⟩, by simp [admitsSecret, hx], by cases y <;> simp [admitsSecret, hb]⟩
    | some x =>
      cases x with
      | none => simp [secretsImply, hx, hb] at h
      | named ns =>
        cases y with
        | none =>
          cases ns with
          | nil => exact absurd hx pa.secrets
          | cons n ns => exact ⟨⟨true, some n⟩, by simp [admitsSecret, hx], by simp [admitsSecret, hb]⟩
        | named ms =>
          simp only [secretsImply, hx, hb, List.all_eq_false] at h
          obtain ⟨n, hn, hm⟩ := h
          exact ⟨⟨true, some n⟩, by simpa [admitsSecret, hx] using hn,
            by simpa [admitsSecret, hb] using hm⟩

/-- A constraint that does not imply another admits a use that the other
refuses. Keys of `volumes` are never relative to the base directory. -/
theorem implies_exact {a b : Constraint} (pa : Plain a) (pb : Plain b)
    (noBase : ∀ l, a.volumes = some (.listed l) → ∀ v ∈ l, ∀ p, v.source ≠ .base p)
    (h : implies a b = false) :
    ∃ (u : Access) (secrets : List Secret), u.real ∧ Fits a u secrets ∧ ¬ Fits b u secrets := by
  have alone : ∀ u : Access, u.real → within a u = true → within b u = false →
      ∃ (u : Access) (secrets : List Secret), u.real ∧ Fits a u secrets ∧ ¬ Fits b u secrets :=
    fun u r h1 h2 => ⟨u, [], r, ⟨h1, by simp⟩, fun hf => by simp [hf.1] at h2⟩
  have bare : admitsContainer a = true →
      within a (.container ⟨some bareFiles, some [], some (.cls .none), some []⟩) = true :=
    fun ha => within_container.2 ⟨fun _ _ => bare_within _, fun _ _ => bound_nil _ _,
      fun _ _ => net_none _, fun _ _ => bound_nil _ _, ha⟩
  simp only [implies, admitsNothing, List.all_cons, List.all_nil, Bool.and_true, Bool.or_eq_false_iff,
    Bool.and_eq_false_iff, Bool.not_eq_false'] at h
  obtain ⟨some_profile, (hs | ⟨hh, hh'⟩) | ⟨hc, hc'⟩⟩ := h
  · obtain ⟨s, h1, h2⟩ := secret_witness pa hs
    have with_secret : ∀ u : Access, u.real → within a u = true →
        ∃ (u : Access) (secrets : List Secret), u.real ∧ Fits a u secrets ∧ ¬ Fits b u secrets :=
      fun u r hu => ⟨u, [s], r, ⟨hu, by simpa using h1⟩, fun hf => by
        simp [hf.2 s (by simp)] at h2⟩
    rcases some_profile with hp | hp
    · exact with_secret .host trivial (within_host.2 hp)
    · exact with_secret _ (by simp [Access.real]) (bare hp)
  · refine alone .host trivial (within_host.2 hh) ?_
    cases hw : within b .host with
    | false => rfl
    | true => simp [within_host.1 hw] at hh'
  · rcases hc' with hb | hc'
    · refine alone _ (by simp [Access.real]) (bare hc) ?_
      cases hw : within b (.container ⟨some bareFiles, some [], some (.cls .none), some []⟩) with
      | false => rfl
      | true => simp [(within_container.1 hw).2.2.2.2] at hb
    · obtain ⟨u, r, h1, h2⟩ := container_witness pa pb hc hc' noBase
      exact alone u r h1 h2

/-! ## What is left out -/

def etc : Constraint := { volumes := some (.listed [⟨.host ["etc"], .ro⟩]) }
def noVolumes : Constraint := { volumes := some (.listed []) }

/-- `volumes: { "/etc": "ro" }` is not said to imply `volumes: false`. -/
example : implies etc noVolumes = false := by decide

/-- Yet it admits no volume either: what is under `/etc` gives the host. -/
theorem etc_admits_none {f : Table} {v : List Volume} {n : NetReach} {p : List Listen}
    (real : (Access.container ⟨some f, some v, some n, some p⟩).real)
    (h : within etc (.container ⟨some f, some v, some n, some p⟩) = true) : v = [] := by
  cases v with
  | nil => rfl
  | cons x xs =>
    exfalso
    obtain ⟨k, hk, hc⟩ := (listAdmits_iff _ _ _).1 ((within_container.1 h).2.1 _ rfl) x (by simp)
    simp only [List.mem_singleton] at hk
    subst hk
    have hx := (real.1 _ rfl x (by simp)).1
    simp only [volumeAdmits, Bool.and_eq_true] at hc
    cases hs : x.source with
    | base q => simp [hs, Source.covers] at hc
    | named q => simp [hs, Source.covers] at hc
    | host q =>
      simp only [hs, Source.covers] at hc
      simp [hs, Source.hostEquivalent, sensitive, hc.1] at hx

/-- `secrets: []` is not said to imply `secrets: false`, which admits as
little. -/
example : implies { secrets := some (.named []) } { secrets := some .none } = false := by decide

example (s : Secret) : admitsSecret { secrets := some (.named []) } s = false := by
  cases h : s.name <;> simp [admitsSecret, h]

/-- Why a component that only the second bounds is not implied: of a use in a
container whose `base_access` is computed, `runs: ["container"]` asks nothing,
and `files: "rw"` is not shown to hold. Lask 0.26.0 said that the first implies
the second. -/
example :
    let a : Constraint := { runs := some [.container] }
    let b : Constraint := { files := some [([], .rw)] }
    let u : Access := .container ⟨none, some [], some (.cls .none), some []⟩
    implies a b = false ∧ within a u = true ∧ within b u = false := by decide

end Within
