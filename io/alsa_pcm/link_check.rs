//! Links //io/alsa_pcm the way a process does, against the sysroot's libasound
//! alone. Built, never run.

fn main() {
    let cards = alsa_pcm::enumerate_cards().expect("enumerate sound cards");
    println!("{}", alsa_pcm::list_cards(&cards));
}
