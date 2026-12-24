import { mount } from "svelte";
import "../app.css";
import "./chrome.css";
import Eq from "./Eq.svelte";
import { refuseDrops } from "../lib/drops";
import { ringForTab } from "../lib/tabring";

refuseDrops();
ringForTab();

mount(Eq, { target: document.getElementById("app")! });
