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

def quitNick (state : State) (nick : String) : State :=
  state.map (fun c => { c with members := removeMember c.members nick })

def renameNick (state : State) (old new : String) : State :=
  state.map fun c =>
    match findMember c.members old with
    | none => c
    | some m => { c with members := setMember (removeMember c.members old) { m with nick := new } }

def rankText (m : Member) : String :=
  (if m.op then "o" else "") ++ (if m.voice then "v" else "")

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

-- Every rename changes only the nickname field; all role facts are retained.
theorem rename_preserves_roles (m : Member) (old new : String) :
    (if key m.nick == key old then { m with nick := new } else m).op = m.op ∧
    (if key m.nick == key old then { m with nick := new } else m).voice = m.voice := by
  cases h : key m.nick == key old <;> simp [h]

theorem removal_excludes_nickname (members : List Member) (nick : String)
    (member : Member) (listed : member ∈ removeMember members nick) :
    key member.nick != key nick := by
  simp only [removeMember, List.mem_filter] at listed
  exact listed.2

def main : IO Unit := do
  let stdin ← IO.getStdin
  let stdout ← IO.getStdout
  let mut state : State := []
  repeat
    let line ← stdin.getLine
    if line.isEmpty then break
    let command := (line.splitOn "\n").head!
    if command == "check" then
      stdout.putStrLn "--snapshot--"
      stdout.putStrLn (snapshot state)
    else if command == "reset" then
      state := []
    else
      state := applyLine state command

end MemberModel

def main : IO Unit := MemberModel.main
