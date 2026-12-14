//! The language model, through the neural network loader node and WASI `fd_control`.
use device::neural_network::*;
use file_system::ControlCommand;
use std::{
    fmt,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::AsRawFd,
};
use story_writer::{Layout, Tensor, fill_mask};

#[repr(align(16))]
struct Aligned<T>(T);

fn control<C: ControlCommand>(file: &File, _: C, value: C::Input) -> io::Result<C::Output>
where
    C::Output: Default,
{
    let input = Aligned(value);
    let mut output = Aligned(C::Output::default());
    // SAFETY: disjoint live input/output, both aligned to 16 bytes. Each command
    // uses its Core-defined payload layout and identifier, never guest pointers.
    let result = unsafe {
        wasm::fd_control(
            file.as_raw_fd(),
            C::IDENTIFIER.raw(),
            core::ptr::from_ref(&input.0).cast(),
            size_of::<C::Input>() as u32,
            core::ptr::from_mut(&mut output.0).cast(),
            size_of::<C::Output>() as u32,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(output.0)
}

#[derive(Debug)]
pub enum OpenError {
    FileMissing(io::Error),
    LoaderMissing(io::Error),
    LoadFailed(io::Error),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileMissing(error) => write!(f, "model file missing: {error}"),
            Self::LoaderMissing(error) => write!(f, "loader missing: {error}"),
            Self::LoadFailed(error) => write!(f, "load failed: {error}"),
        }
    }
}

/// The loaded model and the buffers of one step.
pub struct Model {
    file: File,
    layout: Layout,
    mask: Vec<u8>,
    logits: Vec<f32>,
    bytes: Vec<u8>,
}

fn invalid_model() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "incompatible story model")
}

fn tensor(info: &TensorInfo) -> Tensor<'_> {
    Tensor {
        data_type: info.data_type,
        dimensions: &info.dimensions[..(info.rank as usize).min(MAX_TENSOR_RANK)],
    }
}

impl Model {
    /// Stream the model file at `path` to the loader node and load it with its caches as
    /// states, so that they stay in the device between two tokens.
    pub fn open(path: &str) -> Result<Self, OpenError> {
        let mut model = File::open(path).map_err(OpenError::FileMissing)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(story_writer::LOADER_PATH)
            .map_err(OpenError::LoaderMissing)?;
        // One block at a time: the model is held only by the loader, never by the guest.
        let mut block = vec![0; 4096];
        loop {
            let count = model.read(&mut block).map_err(OpenError::FileMissing)?;
            if count == 0 {
                break;
            }
            file.write_all(&block[..count])
                .map_err(OpenError::LoadFailed)?;
        }
        drop(block);
        let request = LoadRequest::tensorflow_lite().with_flags(LoadRequest::STATES_BY_NAME);
        control(&file, LOAD, request).map_err(OpenError::LoadFailed)?;
        let layout = Self::layout(&file).map_err(OpenError::LoadFailed)?;
        Ok(Self {
            file,
            mask: vec![0; layout.cache_length * 4],
            logits: vec![0.0; story_writer::VOCABULARY],
            bytes: vec![0; story_writer::VOCABULARY * 4],
            layout,
        })
    }

    fn layout(file: &File) -> io::Result<Layout> {
        let count = control(file, GET_INPUT_COUNT, ())?;
        if control(file, GET_OUTPUT_COUNT, ())? == 0 {
            return Err(invalid_model());
        }
        let mut informations = Vec::with_capacity(count as usize);
        for index in 0..count {
            informations.push(control(file, GET_INPUT_INFO, index)?);
        }
        let logits = control(file, GET_OUTPUT_INFO, 0)?;
        let inputs: Vec<_> = informations.iter().map(tensor).collect();
        Layout::check(&inputs, tensor(&logits)).ok_or_else(invalid_model)
    }

    /// Positions of the caches: the prompt and the story together.
    pub fn cache_length(&self) -> usize {
        self.layout.cache_length
    }

    fn write_input(&mut self, index: u32, bytes: Option<&[u8]>) -> io::Result<()> {
        control(&self.file, SET_INPUT_INDEX, index)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(bytes.unwrap_or(&self.mask))
    }

    /// Compute one token at `position` and return the logits of the next one.
    pub fn step(&mut self, token: u32, position: usize) -> io::Result<&mut [f32]> {
        let layout = self.layout;
        self.write_input(layout.token_input, Some(&token.to_le_bytes()))?;
        self.write_input(
            layout.position_input,
            Some(&(position as u32).to_le_bytes()),
        )?;
        fill_mask(&mut self.mask, position);
        self.write_input(layout.mask_input, None)?;
        control(&self.file, COMPUTE, ())?;
        control(&self.file, SET_OUTPUT_INDEX, layout.logits_output)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_exact(&mut self.bytes)?;
        for (logit, bytes) in self.logits.iter_mut().zip(self.bytes.as_chunks::<4>().0) {
            *logit = f32::from_le_bytes(*bytes);
        }
        Ok(&mut self.logits)
    }
}
