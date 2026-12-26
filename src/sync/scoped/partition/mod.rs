mod driver_core;
mod executor;
mod map;
mod plan;
mod read_map;

pub(crate) use driver_core::{drive, drive_for_each, drive_for_each_on, drive_on};
pub use executor::{
    clear_parallel_executor, register_parallel_executor, Executor, ParallelExecutor,
};
pub use map::{
    partition_for_each, partition_for_each_available, partition_for_each_on,
    partition_for_each_with, partition_map, partition_map_available, partition_map_on,
    partition_map_with,
};
pub use plan::{AvailableParallelism, FixedChunk, FixedParts, PartitionPlan, PartitionPolicy};
pub use read_map::{
    partition_read_for_each, partition_read_for_each_available, partition_read_for_each_on,
    partition_read_for_each_with, partition_read_map, partition_read_map_available,
    partition_read_map_on, partition_read_map_with,
};
