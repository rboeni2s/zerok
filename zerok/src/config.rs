use crate::spill::arch::target::Target;


/// The settings of a compiler run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config
{
    /// What the compiler generates.
    pub backend: Backend,

    /// Saves the interference graph of every round of the register allocation, see
    /// `spill::intf_graph::debug`.
    pub debug_graphs: bool,
}


impl Default for Config
{
    /// Returns a config for IIC with the register allocation of SysV64, without debug graphs.
    fn default() -> Self
    {
        Self {
            backend: Backend::Iic {
                allocate_for: Some(Target::SysV64),
            },
            debug_graphs: false,
        }
    }
}


/// What the compiler generates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend
{
    /// IIC for the ice machine.
    ///
    /// With `allocate_for` the register allocation of that target runs first, without any lowering
    /// for the target. The ice machine then runs the spill code, which makes it testable there.
    Iic
    {
        allocate_for: Option<Target>
    },

    /// NASM assembly for `Target`.
    Nasm(Target),
}
