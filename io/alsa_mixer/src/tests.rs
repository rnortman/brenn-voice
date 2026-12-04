use super::*;

/// An element at `index` with a playback volume of `min` to `max` holding
/// `values`, and a switch per channel when `switch`.
fn element(index: u32, min: i64, max: i64, values: &[i64], switch: bool) -> Found {
    Found {
        index,
        volume: Some(Volume {
            min,
            max,
            values: values.to_vec(),
        }),
        switch: switch.then(|| vec![true; values.len()]),
    }
}

/// The Flex's two `PCM` elements as read at the bench: index 0 with two
/// channels at 40 and two switches, index 1 with one of each, both 0 to 60.
fn flex() -> Vec<Found> {
    vec![
        element(0, 0, 60, &[40, 40], true),
        element(1, 0, 60, &[40], true),
    ]
}

fn asked(figures: &[i64]) -> Asked<'_> {
    Asked {
        name: "PCM",
        figures,
    }
}

#[test]
fn the_flex_s_two_elements_are_planned_in_index_order() {
    assert_eq!(
        plan(&asked(&[50, 60]), &flex()),
        Ok(vec![
            Write {
                index: 0,
                figure: 50,
                switch: true
            },
            Write {
                index: 1,
                figure: 60,
                switch: true
            },
        ])
    );
    let mut reversed = flex();
    reversed.reverse();
    assert_eq!(
        plan(&asked(&[50, 60]), &reversed),
        plan(&asked(&[50, 60]), &flex())
    );
    assert!(plan(&asked(&[0, 0]), &flex()).is_ok(), "the range's ends");
}

#[test]
fn a_count_of_figures_other_than_the_elements_is_refused() {
    for figures in [&[50][..], &[50, 50, 50][..], &[][..]] {
        assert_eq!(
            plan(&asked(figures), &flex()),
            Err(Refusal::Count {
                figures: figures.len(),
                elements: 2
            })
        );
    }
}

#[test]
fn no_element_of_the_name_is_a_count_of_none() {
    assert_eq!(
        plan(&asked(&[50]), &[]),
        Err(Refusal::Count {
            figures: 1,
            elements: 0
        })
    );
}

#[test]
fn a_figure_outside_an_element_s_range_is_refused() {
    assert_eq!(
        plan(&asked(&[50, 61]), &flex()),
        Err(Refusal::OutOfRange {
            index: 1,
            figure: 61,
            min: 0,
            max: 60
        })
    );
    assert_eq!(
        plan(&asked(&[-1, 50]), &flex()),
        Err(Refusal::OutOfRange {
            index: 0,
            figure: -1,
            min: 0,
            max: 60
        })
    );
    let narrow = [element(0, 10, 20, &[15], true)];
    assert!(plan(&asked(&[9]), &narrow).is_err());
    assert!(plan(&asked(&[21]), &narrow).is_err());
}

#[test]
fn an_element_with_no_playback_volume_is_refused() {
    let found = [
        element(0, 0, 60, &[40, 40], true),
        Found {
            index: 1,
            volume: None,
            switch: Some(vec![true]),
        },
    ];
    assert_eq!(
        plan(&asked(&[50, 50]), &found),
        Err(Refusal::NoVolume { index: 1 })
    );
}

#[test]
fn an_element_with_no_playback_switch_gets_a_volume_and_no_switch() {
    let found = [
        element(0, 0, 60, &[40, 40], false),
        element(1, 0, 60, &[40], true),
    ];
    assert_eq!(
        plan(&asked(&[50, 50]), &found),
        Ok(vec![
            Write {
                index: 0,
                figure: 50,
                switch: false
            },
            Write {
                index: 1,
                figure: 50,
                switch: true
            },
        ])
    );
}

#[test]
fn a_read_back_holds_a_write_only_with_every_channel_at_the_figure_and_every_switch_on() {
    let write = Write {
        index: 0,
        figure: 50,
        switch: true,
    };
    assert!(holds(&write, &element(0, 0, 60, &[50, 50], true)));
    assert!(!holds(&write, &element(0, 0, 60, &[50, 49], true)));
    let mut off = element(0, 0, 60, &[50, 50], true);
    off.switch = Some(vec![true, false]);
    assert!(!holds(&write, &off));
    assert!(!holds(&write, &element(0, 0, 60, &[50, 50], false)));
    let unswitched = Write {
        switch: false,
        ..write
    };
    assert!(holds(&unswitched, &element(0, 0, 60, &[50, 50], false)));
}

#[test]
fn each_failure_names_what_it_found() {
    let refused = MixerError::Refused {
        name: "PCM".to_owned(),
        why: Refusal::OutOfRange {
            index: 1,
            figure: 61,
            min: 0,
            max: 60,
        },
        found: vec![
            element(0, 0, 60, &[40, 40], true),
            Found {
                index: 1,
                volume: Some(Volume {
                    min: 0,
                    max: 60,
                    values: vec![40],
                }),
                switch: None,
            },
        ],
    };
    assert_eq!(
        refused.to_string(),
        "the \"PCM\" elements: 61 is outside element 1's range, 0 to 60; found \
         index 0: volume 0 to 60 at [40, 40], switch [on, on]; \
         index 1: volume 0 to 60 at [40], no switch"
    );
    let none = MixerError::Refused {
        name: "PCM".to_owned(),
        why: Refusal::Count {
            figures: 2,
            elements: 0,
        },
        found: vec![],
    };
    assert_eq!(
        none.to_string(),
        "the \"PCM\" elements: 2 figures for 0 elements of the name; \
         one figure per element is required; found none"
    );
    let write = MixerError::Write {
        name: "PCM".to_owned(),
        index: 1,
        volume_written: false,
        detail: "Input/output error".to_owned(),
    };
    assert_eq!(
        write.to_string(),
        "the \"PCM\" element 1 refused its volume write: Input/output error"
    );
    let switch = MixerError::Write {
        name: "PCM".to_owned(),
        index: 1,
        volume_written: true,
        detail: "Input/output error".to_owned(),
    };
    assert_eq!(
        switch.to_string(),
        "the \"PCM\" element 1 took its volume and refused its switch write: \
         Input/output error"
    );
    let open = MixerError::Open {
        device: "hw:2".to_owned(),
        detail: "No such device".to_owned(),
    };
    assert_eq!(
        open.to_string(),
        "the mixer of hw:2 could not be read: No such device"
    );
    let reopen = MixerError::ReadBackOpen {
        device: "hw:2".to_owned(),
        detail: "No such device".to_owned(),
    };
    assert_eq!(
        reopen.to_string(),
        "every element was written; the mixer of hw:2 could not be reopened \
         to read them back: No such device"
    );
    let back = MixerError::ReadBack {
        name: "PCM".to_owned(),
        wrote: Write {
            index: 0,
            figure: 50,
            switch: true,
        },
        read: Some(element(0, 0, 60, &[50, 49], true)),
    };
    assert_eq!(
        back.to_string(),
        "the \"PCM\" element 0 was written 50 with its switch on and reads back \
         index 0: volume 0 to 60 at [50, 49], switch [on, on]"
    );
    assert_eq!(
        Refusal::NoVolume { index: 1 }.to_string(),
        "element 1 has no playback volume"
    );
}
