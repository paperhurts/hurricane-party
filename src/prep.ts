import { mount } from "svelte";
import "./app.css";
import Prep from "./Prep.svelte";
import { refuseDrops } from "./lib/drops";
import { ringForTab } from "./lib/tabring";

refuseDrops();
ringForTab();

// Hurricane Party Planning (#163): a decorated window of its own, opened on
// demand (O5), like the video window.
mount(Prep, { target: document.getElementById("app")! });
