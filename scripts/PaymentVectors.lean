import UPOW.Devnet08.Next

def main (args : List String) : IO Unit := do
  for arg in args do
    let some h := arg.toNat? | throw (IO.userError "Invalid height")
    IO.println s!"payment-vector,{h},{UPOW.Next.reward h},{UPOW.Next.issued h}"
