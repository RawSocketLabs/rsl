use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

/// Background worker that consumes submitted sample blocks.
pub struct Pipeline {
    /// Queues owned sample blocks for the worker.
    sender: Sender<Vec<f32>>,

    /// Handle for the thread that drains the receiver.
    worker: JoinHandle<()>,
}

impl Pipeline {
    pub fn start() -> Self {
        let (sender, receiver) = mpsc::channel();
        let worker = thread::spawn(move || consume(receiver));
        Self { sender, worker }
    }

    pub fn submit(&self, samples: Vec<f32>) {
        self.sender.send(samples).unwrap();
    }
}

fn consume(receiver: Receiver<Vec<f32>>) {
    while let Ok(samples) = receiver.recv() {
        process(&samples);
    }
}

fn process(_samples: &[f32]) {}
