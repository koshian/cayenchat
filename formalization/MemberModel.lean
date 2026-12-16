import Lean

namespace MemberModel

structure Member where
  nick : String
  op : Bool := false
  voice : Bool := false
  deriving Repr, BEq

structure Channel where
  name : String
  members : List Member := []
  namesDone : Bool := false
  deriving Repr

abbrev State := List Channel

inductive Event where
  | join (channel : String)
  | memberJoin (channel nick : String)
  | names (channel : String) (members : List Member)
  | namesEnd (channel : String)
  | part (channel nick : String)
  | kick (channel nick : String)
  | leave (channel : String)
  | quit (nick : String)
  | nick (old new : String)
  | mode (channel nick mode : String)
  | ignore
  deriving Repr

def foldChar (c : Char) : Char :=
  if c >= 'A' && c <= 'Z' then c.toLower else
  match c with
  | '[' => '{'
  | ']' => '}'
  | '\\' => '|'
  | '^' => '~'
  | _ => c

def key (s : String) : String := String.mk (s.toList.map foldChar)

def findMember (members : List Member) (nick : String) : Option Member :=
  members.find? (fun m => key m.nick == key nick)

def setMember (members : List Member) (member : Member) : List Member :=
  member :: members.filter (fun m => key m.nick != key member.nick)

def renamedMember (member : Member) (new : String) : Member :=
  { member with nick := new }

def removeMember (members : List Member) (nick : String) : List Member :=
  members.filter (fun m => key m.nick != key nick)

def joinMember (members : List Member) (nick : String) : List Member :=
  match findMember members nick with
  | some _ => members
  | none => setMember members { nick := nick }

def updateChannel (state : State) (name : String) (f : Channel → Channel) : State :=
  state.map fun channel =>
    if key channel.name == key name then f channel else channel

def ensureEmpty (state : State) (name : String) : State :=
  (state.filter (fun c => key c.name != key name)) ++ [{ name := name }]

def renameMember (members : List Member) (old new : String) : List Member :=
  match findMember members old with
  | none => members
  | some member => setMember (removeMember members old) (renamedMember member new)

def quitNick (state : State) (nick : String) : State :=
  state.map (fun c => { c with members := removeMember c.members nick })

def renameNick (state : State) (old new : String) : State :=
  state.map fun c =>
    { c with members := renameMember c.members old new }

def rankText (m : Member) : String :=
  (if m.op then "o" else "") ++ (if m.voice then "v" else "")

def memberLabel (m : Member) : String :=
  if m.op then "@" ++ m.nick else if m.voice then "+" ++ m.nick else m.nick

def parse (line : String) : Event := Id.run do
  let fields := line.splitOn "|"
  match fields with
  | ["join", channel] => return .join channel
  | ["member-join", channel, nick] => return .memberJoin channel nick
  | ["names", channel, entries] =>
      let members := entries.splitOn "," |>.filterMap fun entry =>
        match entry.splitOn ":" with
        | [nick, ranks] => some { nick := nick, op := ranks.contains 'o', voice := ranks.contains 'v' }
        | _ => none
      return .names channel members
  | ["names-end", channel] => return .namesEnd channel
  | ["part", channel, nick] => return .part channel nick
  | ["kick", channel, nick] => return .kick channel nick
  | ["leave", channel] => return .leave channel
  | ["quit", nick] => return .quit nick
  | ["nick", old, new] => return .nick old new
  | ["mode", channel, nick, mode] => return .mode channel nick mode
  | _ => return .ignore

def step (state : State) (event : Event) : State := Id.run do
  match event with
  | .join channel => return ensureEmpty state channel
  | .memberJoin channel nick =>
      return updateChannel state channel (fun c => { c with members := joinMember c.members nick })
  | .names channel listed =>
      return updateChannel state channel fun c =>
        { c with members := listed.foldl setMember (if c.namesDone then [] else c.members), namesDone := false }
  | .namesEnd channel =>
      return updateChannel state channel (fun c => { c with namesDone := true })
  | .part channel nick =>
      return updateChannel state channel (fun c => { c with members := removeMember c.members nick })
  | .kick channel nick =>
      return updateChannel state channel (fun c => { c with members := removeMember c.members nick })
  | .leave channel => return state.filter (fun c => key c.name != key channel)
  | .quit nick => return quitNick state nick
  | .nick old new => return renameNick state old new
  | .mode channel nick mode =>
      return updateChannel state channel fun c =>
        match findMember c.members nick with
        | none => c
        | some m =>
            let updated := if mode == "+o" then { m with op := true }
              else if mode == "-o" then { m with op := false }
              else if mode == "+v" then { m with voice := true }
              else if mode == "-v" then { m with voice := false }
              else m
            { c with members := setMember c.members updated }
  | .ignore => return state

def applyLine (state : State) (line : String) : State := step state (parse line)

def snapshot (state : State) : String := Id.run do
  let channels := state.toArray.qsort (fun a b => a.name ≤ b.name)
  let rows := channels.map fun c =>
    let members := c.members.toArray.qsort (fun a b => key a.nick ≤ key b.nick)
    c.name ++ "|" ++ String.intercalate "," (members.toList.map fun m => rankText m ++ ":" ++ m.nick)
  return String.intercalate ";" rows.toList

def namesOutput (state : State) (channel : String) : String := Id.run do
  let some roster := state.find? (fun c => key c.name == key channel) | return "-"
  let members := roster.members.toArray.qsort (fun a b => key a.nick ≤ key b.nick)
  return String.intercalate "," (members.toList.map fun m =>
    m.nick ++ ":" ++ (if m.op then "@" else if m.voice then "+" else "") ++ ":" ++
      (if m.op then "1" else "0"))

-- renameNick inserts this value, so roles survive the executable NICK transition.
theorem rename_preserves_roles (m : Member) (new : String) :
    (renamedMember m new).op = m.op ∧ (renamedMember m new).voice = m.voice := by
  simp [renamedMember]

theorem renameMember_preserves_roles (members : List Member) (m : Member) (new : String)
    (found : findMember members m.nick = some m) :
    (findMember (renameMember members m.nick new) new).map
      (fun moved => (moved.op, moved.voice)) = some (m.op, m.voice) := by
  simp only [renameMember, found]
  simp [findMember, setMember, renamedMember, key, foldChar]

theorem renameNick_preserves_member_roles (state : State) (channel : Channel)
    (m : Member) (new : String) (listed : channel ∈ state)
    (found : findMember channel.members m.nick = some m) :
    ∃ renamed ∈ renameNick state m.nick new,
      renamed.name = channel.name ∧
      (findMember renamed.members new).map (fun moved => (moved.op, moved.voice)) =
        some (m.op, m.voice) := by
  let renamed : Channel := { channel with members := renameMember channel.members m.nick new }
  have renamedListed : renamed ∈ renameNick state m.nick new := by
    apply List.mem_map.mpr
    exact ⟨channel, listed, rfl⟩
  refine ⟨renamed, renamedListed, rfl, ?_⟩
  exact renameMember_preserves_roles channel.members m new found

theorem removal_excludes_nickname (members : List Member) (nick : String)
    (member : Member) (listed : member ∈ removeMember members nick) :
    key member.nick != key nick := by
  simp only [removeMember, List.mem_filter] at listed
  exact listed.2

def memberRel (a b : Member) : Prop := key a.nick ≠ key b.nick
def rosterUnique (members : List Member) : Prop := members.Pairwise memberRel
def good (state : State) : Prop := ∀ channel ∈ state, rosterUnique channel.members

theorem rosterUnique_filter (members : List Member) (keep : Member → Bool)
    (unique : rosterUnique members) : rosterUnique (members.filter keep) :=
  unique.filter keep

theorem rosterUnique_setMember (members : List Member) (member : Member)
    (unique : rosterUnique members) : rosterUnique (setMember members member) := by
  simp only [setMember, List.pairwise_cons]
  constructor
  · intro other listed
    rcases List.mem_filter.mp listed with ⟨_memberListed, filterEq⟩
    have distinct : key other.nick ≠ key member.nick := by
      intro equal
      have falseFilter : (key other.nick != key member.nick) = false := by simp [equal]
      rw [falseFilter] at filterEq
      contradiction
    exact Ne.symm distinct
  · exact rosterUnique_filter members (fun other => key other.nick != key member.nick) unique

theorem rosterUnique_removeMember (members : List Member) (nick : String)
    (unique : rosterUnique members) : rosterUnique (removeMember members nick) := by
  exact rosterUnique_filter members (fun member => key member.nick != key nick) unique

theorem rosterUnique_renameMember (members : List Member) (old new : String)
    (unique : rosterUnique members) : rosterUnique (renameMember members old new) := by
  unfold renameMember
  split
  · exact unique
  · exact rosterUnique_setMember _ _ (rosterUnique_removeMember _ _ unique)

theorem rosterUnique_joinMember (members : List Member) (nick : String)
    (unique : rosterUnique members) : rosterUnique (joinMember members nick) := by
  unfold joinMember
  split
  · exact unique
  · exact rosterUnique_setMember _ _ unique

theorem rosterUnique_foldSetMember (members : List Member) (initial : List Member)
    (unique : rosterUnique initial) :
    rosterUnique (members.foldl setMember initial) := by
  induction members generalizing initial with
  | nil => exact unique
  | cons member rest ih =>
      simp only [List.foldl_cons]
      exact ih _ (rosterUnique_setMember _ _ unique)

theorem updateChannel_good (state : State) (name : String) (f : Channel → Channel)
    (goodState : good state)
    (preserves : ∀ channel, rosterUnique channel.members → rosterUnique (f channel).members) :
    good (updateChannel state name f) := by
  intro channel listed
  simp only [updateChannel, List.mem_map] at listed
  rcases listed with ⟨original, originalListed, rfl⟩
  have originalGood := goodState original originalListed
  by_cases matched : (key original.name == key name) = true
  · simpa [updateChannel, matched] using preserves original originalGood
  · simpa [updateChannel, matched] using originalGood

theorem map_good (state : State) (f : Channel → Channel)
    (goodState : good state)
    (preserves : ∀ channel, rosterUnique channel.members → rosterUnique (f channel).members) :
    good (state.map f) := by
  intro channel listed
  rcases List.mem_map.mp listed with ⟨original, originalListed, equality⟩
  subst channel
  exact preserves original (goodState original originalListed)

theorem step_preserves_good (state : State) (event : Event)
    (goodState : good state) : good (step state event) := by
  cases event with
  | join name =>
      intro channel listed
      change channel ∈ state.filter (fun c => key c.name != key name) ++ [{ name := name }] at listed
      rcases List.mem_append.mp listed with listed | listed
      · exact goodState channel (List.mem_filter.mp listed).1
      · simp only [List.mem_singleton] at listed
        subst channel
        simp [rosterUnique]
  | memberJoin name nick =>
      exact updateChannel_good state name _ goodState (by
        intro channel unique
        exact rosterUnique_joinMember channel.members nick unique)
  | names name members =>
      exact updateChannel_good state name _ goodState (by
        intro channel unique
        cases channel.namesDone with
        | false => exact rosterUnique_foldSetMember members channel.members unique
        | true => exact rosterUnique_foldSetMember members [] (by simp [rosterUnique]))
  | namesEnd name =>
      exact updateChannel_good state name _ goodState (by intro channel unique; exact unique)
  | part name nick =>
      exact updateChannel_good state name _ goodState (by
        intro channel unique
        exact rosterUnique_removeMember channel.members nick unique)
  | kick name nick =>
      exact updateChannel_good state name _ goodState (by
        intro channel unique
        exact rosterUnique_removeMember channel.members nick unique)
  | leave name =>
      intro channel listed
      have originalListed : channel ∈ state := (List.mem_filter.mp listed).1
      exact goodState channel originalListed
  | quit nick =>
      exact map_good state (fun channel => { channel with members := removeMember channel.members nick })
        goodState (by intro channel unique; exact rosterUnique_removeMember _ _ unique)
  | nick old new =>
      exact map_good state (fun channel => { channel with members := renameMember channel.members old new })
        goodState (by intro channel unique; exact rosterUnique_renameMember _ _ _ unique)
  | mode name nick mode =>
      exact updateChannel_good state name _ goodState (by
        intro channel unique
        cases found : findMember channel.members nick with
        | none => simpa [found] using unique
        | some member => exact rosterUnique_setMember _ _ unique)
  | ignore => exact goodState

theorem empty_good : good [] := by
  intro channel listed
  simp at listed

theorem applyLine_preserves_good (state : State) (line : String)
    (goodState : good state) : good (applyLine state line) :=
  step_preserves_good state (parse line) goodState

theorem all_input_lines_preserve_good (lines : List String) :
    good (lines.foldl applyLine []) := by
  have preserve (lines : List String) (state : State) (stateGood : good state) :
      good (lines.foldl applyLine state) := by
    induction lines generalizing state with
    | nil => exact stateGood
    | cons line rest ih =>
        simp only [List.foldl_cons]
        exact ih _ (applyLine_preserves_good _ _ stateGood)
  exact preserve lines [] empty_good

def main : IO Unit := do
  let stdin ← IO.getStdin
  let stdout ← IO.getStdout
  let mut state : State := []
  let mut publicOutput := "-"
  repeat
    let line ← stdin.getLine
    if line.isEmpty then break
    let command := (line.splitOn "\n").head!
    if command == "check" then
      stdout.putStrLn "--snapshot--"
      stdout.putStrLn (snapshot state)
      stdout.putStrLn "--public--"
      stdout.putStrLn publicOutput
      publicOutput := "-"
    else if command == "reset" then
      state := []
      publicOutput := "-"
    else
      state := applyLine state command
      publicOutput := match command.splitOn "|" with
        | ["names-end", channel] => namesOutput state channel
        | _ => "-"

end MemberModel

def main : IO Unit := MemberModel.main
