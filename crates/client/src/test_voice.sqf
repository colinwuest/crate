if (!isNil "avt_unit" && {!isNull avt_unit}) then { deleteVehicle avt_unit; };
{ player removeAction _x } forEach (missionNamespace getVariable ["avt_actions", []]);
avt_actions = [];
avt_radio = "";
avt_unit = (createGroup [west, true]) createUnit ["B_Soldier_F", player getPos [5, getDir player], [], 0, "CAN_COLLIDE"];
avt_unit setDir (getDir player + 180);
avt_unit disableAI "MOVE";
avt_unit setUnitPos "UP";
avt_unit setBehaviour "CARELESS";
avt_unit setCaptive true;
avt_unit allowDamage false;
removeBackpack avt_unit;
avt_unit addBackpack "B_Carryall_khk";
clearAllItemsFromBackpack avt_unit;
if (isNil "avt_handler") then {
    avt_handler = ["acre_sys_radio_returnRadioId", {
        params ["_unit", "_radio"];
        if (_unit isEqualTo avt_unit) then {
            avt_unit addItemToBackpack _radio;
            avt_radio = _radio;
            ["acre_acknowledgeId", [_radio, _unit]] call CBA_fnc_serverEvent;
        };
    }] call CBA_fnc_addEventHandler;
};
avt_giveRadio = {
    private _mine = [] call acre_api_fnc_getCurrentRadio;
    if (_mine == "") exitWith { hint "You have no radio, so the soldier has none either."; };
    if (avt_radio != "") then { avt_unit removeItemFromBackpack avt_radio; };
    avt_radio = "";
    ["acre_getRadioId", [avt_unit, [_mine] call acre_api_fnc_getBaseRadio, "acre_sys_radio_returnRadioId", _mine]] call CBA_fnc_serverEvent;
    hint "The soldier has a copy of your radio, on the same channel.";
};
avt_say = {
    params ["", "", "", "_mode"];
    if (_mode in ["radio-talk", "radio-repeat"] && {avt_radio == ""}) exitWith { hint "The soldier has no radio. Use 'copy my radio' first."; };
    copyToClipboard format ["crate-test:%1,%2,%3", netId avt_unit, _mode, avt_radio];
    hint format ["Soldier: %1", _mode];
};
{
    _x params ["_title", "_code", "_argument"];
    avt_actions pushBack (player addAction ["<t color='#80c0ff'>Soldier: " + _title + "</t>", _code, _argument, 0, false, true]);
} forEach [
    ["talk", avt_say, "direct-talk"],
    ["repeat what I say", avt_say, "direct-repeat"],
    ["talk on the radio", avt_say, "radio-talk"],
    ["repeat what I say on the radio", avt_say, "radio-repeat"],
    ["be quiet", avt_say, "quiet"],
    ["copy my radio again", { [] call avt_giveRadio }, ""],
    ["go 300 m further away", { avt_unit setPos (player getPos [(player distance2D avt_unit) + 300, player getDir avt_unit]); hint format ["Soldier is %1 m away.", round (player distance2D avt_unit)]; }, ""],
    ["come back", { avt_unit setPos (player getPos [5, getDir player]); avt_unit setDir (getDir player + 180); }, ""]
];
[] call avt_giveRadio;
