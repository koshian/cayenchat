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
  | none => members ++ [{ nick := nick }]

def updateChannel (state : State) (name : String) (f : Channel → Channel) : State := Id.run do
  let mut found := false
  let mut result := []
  for channel in state do
    if key channel.name == key name then
      found := true
      result := result ++ [f channel]
    else
      result := result ++ [channel]
  if found then return result else return state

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

def applyLine (state : State) (line : String) : State := Id.run do
  let fields := line.splitOn "|"
  match fields with
  | ["join", channel] => return ensureEmpty state channel
  | ["member-join", channel, nick] =>
      return updateChannel state channel (fun c => { c with members := joinMember c.members nick })
  | ["names", channel, entries] =>
      let listed := entries.splitOn "," |>.filterMap fun entry =>
        match entry.splitOn ":" with
        | [nick, ranks] => some { nick := nick, op := ranks.contains 'o', voice := ranks.contains 'v' }
        | _ => none
      return updateChannel state channel fun c => Id.run do
        let mut members := c.members
        if c.namesDone then members := []
        for member in listed do
          members := setMember members member
        return { c with members := members, namesDone := false }
  | ["names-end", channel] =>
      return updateChannel state channel (fun c => { c with namesDone := true })
  | ["part", channel, nick] =>
      return updateChannel state channel (fun c => { c with members := removeMember c.members nick })
  | ["kick", channel, nick] =>
      return updateChannel state channel (fun c => { c with members := removeMember c.members nick })
  | ["leave", channel] => return state.filter (fun c => key c.name != key channel)
  | ["quit", nick] => return quitNick state nick
  | ["nick", old, new] => return renameNick state old new
  | ["mode", channel, nick, mode] =>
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
  | _ => return state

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

theorem renameNick_preserves_member_roles (members : List Member) (m : Member) (new : String)
    (found : findMember members m.nick = some m) :
    (renameNick [{ name := "#a", members := members }] m.nick new).map
      (fun channel => (findMember channel.members new).map
        (fun moved => (moved.op, moved.voice))) = [some (m.op, m.voice)] := by
  simp only [renameNick, List.map_cons, List.map_nil]
  simpa using congrArg (fun observation => [observation])
    (renameMember_preserves_roles members m new found)

theorem removal_excludes_nickname (members : List Member) (nick : String)
    (member : Member) (listed : member ∈ removeMember members nick) :
    key member.nick != key nick := by
  simp only [removeMember, List.mem_filter] at listed
  exact listed.2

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
